#!/bin/bash
set -euo pipefail

root="$(cd "$(dirname "$0")/../.." && pwd)"
cd "$root"

audience="${1:-internal}"
case "$audience" in
  internal|external) ;;
  *) echo "Usage: $0 [internal|external]" >&2; exit 2 ;;
esac

if [[ -f .env.local && -z "${CI:-}" ]]; then
  source .env.local
fi
: "${AC_API_KEY_PATH:?Set AC_API_KEY_PATH to the absolute path of the .p8 file}"
: "${AC_API_KEY_ID:?Set AC_API_KEY_ID}"
: "${AC_API_ISSUER_ID:?Set AC_API_ISSUER_ID}"
[[ "$AC_API_KEY_PATH" == /* && -r "$AC_API_KEY_PATH" ]] || {
  echo "AC_API_KEY_PATH must be an absolute path to a readable private key." >&2
  exit 2
}

work="$root/target/testflight"
mkdir -p "$work"
lock="$work/release.lock"
if ! mkdir "$lock" 2>/dev/null; then
  echo "Another release is using $work. If it was interrupted, remove the empty lock directory and retry." >&2
  exit 2
fi
trap 'rmdir "$lock"' EXIT

project=(-project apps/ios/Zeronium.xcodeproj -scheme Zeronium -configuration Release
  -destination 'generic/platform=iOS' -derivedDataPath "$work/DerivedData")
settings="$(xcodebuild "${project[@]}" -showBuildSettings -json CODE_SIGNING_ALLOWED=NO)"
setting() {
  jq -er --arg key "$1" '.[] | select(.target == "Zeronium") | .buildSettings[$key] | select(length > 0)' <<< "$settings"
}
team="$(setting DEVELOPMENT_TEAM)"
bundle="$(setting PRODUCT_BUNDLE_IDENTIFIER)"
version="$(setting MARKETING_VERSION)"

api_host=https://api.appstoreconnect.apple.com
api() {
  local url="$1" token
  shift
  # Only send the key's signed token to App Store Connect, including pagination.
  [[ "$url" == "$api_host/"* ]] || return 2
  token="$(node - "$AC_API_KEY_PATH" "$AC_API_KEY_ID" "$AC_API_ISSUER_ID" <<'JS'
const { readFileSync } = require('node:fs');
const { sign } = require('node:crypto');

const [path, kid, iss] = process.argv.slice(2);
const now = Math.floor(Date.now() / 1000);
const encode = value => Buffer.from(JSON.stringify(value)).toString('base64url');
const header = encode({ alg: 'ES256', kid, typ: 'JWT' });
const payload = encode({ iss, iat: now, exp: now + 300, aud: 'appstoreconnect-v1' });
const message = header + '.' + payload;
const signature = sign('sha256', Buffer.from(message), {
  key: readFileSync(path),
  dsaEncoding: 'ieee-p1363',
});
process.stdout.write(message + '.' + signature.toString('base64url'));
JS
)"
  curl --globoff --silent --show-error --fail-with-body --connect-timeout 15 --max-time 60 \
    -H "Authorization: Bearer $token" -H 'Content-Type: application/json' "$url" "$@"
}

app="$(api "$api_host/v1/apps?filter[bundleId]=$bundle&fields[apps]=bundleId" |
  jq -er 'if (.data | length) == 1 then .data[0].id else error("Expected one App Store Connect app") end')"

# Include uploaded builds that haven't appeared in /builds yet.
latest=0
for resource in builds buildUploads; do
  if [[ "$resource" == builds ]]; then
    url="$api_host/v1/builds?filter[app]=$app&fields[builds]=version&limit=200"
    field=version
  else
    url="$api_host/v1/apps/$app/buildUploads?fields[buildUploads]=cfBundleVersion&limit=200"
    field=cfBundleVersion
  fi
  while [[ -n "$url" ]]; do
    page="$(api "$url")"
    page_max="$(jq -er --arg field "$field" '
      [.data[].attributes[$field] | capture("^(?<major>[0-9]+)(\\.[0-9]+){0,2}$").major | tonumber]
      | max // 0' <<< "$page")"
    if (( page_max > latest )); then latest="$page_max"; fi
    url="$(jq -r '.links.next // empty' <<< "$page")"
  done
done
build="$((latest + 1))"
if [[ -n "${GITHUB_RUN_NUMBER:-}" ]]; then
  # Keep retries distinct even if an accepted upload isn't visible yet.
  floor="$((GITHUB_RUN_NUMBER * 10 + GITHUB_RUN_ATTEMPT))"
  if (( floor > build )); then build="$floor"; fi
fi
echo "Preparing Zeronium $version ($build) for $audience TestFlight."

output="$(mktemp -d "$work/$version-$build.XXXXXX")"
archive="$output/Zeronium.xcarchive"
xcodebuild "${project[@]}" -archivePath "$archive" archive \
  CODE_SIGNING_ALLOWED=NO CURRENT_PROJECT_VERSION="$build"

# Give Xcode the archive's app entitlements before it re-signs for distribution.
codesign --force --sign - --entitlements apps/ios/Zeronium.entitlements \
  "$archive/Products/Applications/Zeronium.app"

options="$output/ExportOptions.plist"
plutil -create xml1 "$options"
plutil -insert method -string app-store-connect "$options"
plutil -insert destination -string upload "$options"
plutil -insert signingStyle -string automatic "$options"
plutil -insert teamID -string "$team" "$options"
plutil -insert manageAppVersionAndBuildNumber -bool false "$options"
if [[ "$audience" == internal ]]; then
  plutil -insert testFlightInternalTestingOnly -bool true "$options"
fi
xcodebuild -exportArchive -archivePath "$archive" -exportPath "$output/export" \
  -exportOptionsPlist "$options" -allowProvisioningUpdates \
  -authenticationKeyPath "$AC_API_KEY_PATH" -authenticationKeyID "$AC_API_KEY_ID" \
  -authenticationKeyIssuerID "$AC_API_ISSUER_ID"

deadline=$((SECONDS + 1800))
build_id=
while (( SECONDS < deadline )); do
  if response="$(api "$api_host/v1/builds?filter[app]=$app&filter[version]=$build&filter[preReleaseVersion.version]=$version&filter[preReleaseVersion.platform]=IOS&fields[builds]=version,processingState")"; then
    state="$(jq -er '[.data[].attributes.processingState][0] // "NOT_FOUND"' <<< "$response")"
    echo "Build $version ($build): $state"
    case "$state" in
      VALID) build_id="$(jq -er '.data[0].id' <<< "$response")"; break ;;
      FAILED|INVALID) exit 4 ;;
    esac
  else
    echo "App Store Connect is temporarily unavailable while checking build $build." >&2
  fi
  sleep 15
done
if [[ -z "$build_id" ]]; then
  echo "Build $version ($build) did not finish processing within thirty minutes." >&2
  exit 5
fi

if [[ "$audience" == external ]]; then
  groups="$(api "$api_host/v1/betaGroups?filter[app]=$app&fields[betaGroups]=name,isInternalGroup&limit=200")"
  external_count="$(jq '[.data[] | select(.attributes.isInternalGroup == false)] | length' <<< "$groups")"
  case "$external_count" in
    0)
      group_id="$(api "$api_host/v1/betaGroups" -X POST --data \
        "$(jq -nc --arg app "$app" '{data:{type:"betaGroups",attributes:{name:"External Testers"},relationships:{app:{data:{type:"apps",id:$app}}}}}')" |
        jq -er '.data.id')"
      ;;
    1)
      group_id="$(jq -er '.data[] | select(.attributes.isInternalGroup == false) | .id' <<< "$groups")"
      ;;
    *)
      echo "Found $external_count external beta groups. Add build $build to the intended group in App Store Connect." >&2
      exit 6
      ;;
  esac
  api "$api_host/v1/betaGroups/$group_id/relationships/builds" -X POST --data \
    "$(jq -nc --arg build "$build_id" '{data:[{type:"builds",id:$build}]}')"
  api "$api_host/v1/betaAppReviewSubmissions" -X POST --data \
    "$(jq -nc --arg build "$build_id" '{data:{type:"betaAppReviewSubmissions",relationships:{build:{data:{type:"builds",id:$build}}}}}')" |
    jq -r '.data.attributes.betaReviewState'
fi

echo "TestFlight build: https://appstoreconnect.apple.com/apps/$app/testflight/ios/$build_id"
