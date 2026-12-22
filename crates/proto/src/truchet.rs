use serde::{Deserialize, Serialize};

use crate::Space;

/// Grid dimension of Zeronium's procedural project Truchet tile (3×3 cells).
pub const TRUCHET_GRID: usize = 3;

/// Stroke width as a fraction of one cell's side length (0.28 => half-width 0.14).
pub const TRUCHET_STROKE_RATIO: f32 = 0.28;

/// Files in a project's folder that are its picture when it has no emoji of its own,
/// first found wins: the icons web apps, Tauri apps and repositories commonly ship.
/// Desktop and iOS look for the same ones; the Truchet tile stands in when none is there.
pub const PROJECT_ARTWORK_PATHS: [&str; 11] = [
    "public/apple-touch-icon.png",
    "apple-touch-icon.png",
    "public/favicon.png",
    "public/icon.png",
    "public/logo.png",
    "favicon.png",
    "app/icon.png",
    "src/app/icon.png",
    "src-tauri/icons/icon.png",
    "assets/icon.png",
    "src/assets/icon.png",
];

/// A project picture file bigger than this is passed over.
pub const PROJECT_ARTWORK_MAX_BYTES: u64 = 2 * 1024 * 1024;

/// Deterministic 3×3 Truchet tile specification shared across desktop, iOS, and Android.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TruchetTile {
    /// 9-bit orientation mask (bit `y * 3 + x`, `x` and `y` in `0..3`).
    /// Bit 0 draws quarter-circle arcs centered at cell corners `(0, 0)` and `(1, 1)`;
    /// bit 1 draws quarter-circle arcs centered at `(1, 0)` and `(0, 1)`.
    pub mask: u16,
    /// Background fill RGB (`0xRRGGBB`, Zeronium palette step 900).
    pub bg: u32,
    /// Arc RGB for even cells `(x + y) % 2 == 0` (Zeronium palette step 400).
    pub primary: u32,
    /// Arc RGB for odd cells `(x + y) % 2 == 1` (adjacent `+2` wheel hue, step 300).
    pub secondary: u32,
}

#[derive(Clone, Copy)]
struct HueEntry {
    name: &'static str,
    step_300: u32,
    step_400: u32,
    step_900: u32,
}

/// Exact Zeronium 17-hue palette wheel from `apps/zgx/ui/ds/palette.luau`.
const WHEEL: [HueEntry; 17] = [
    HueEntry { name: "red", step_300: 0xffada6, step_400: 0xf9837b, step_900: 0x5f201e },
    HueEntry { name: "orange", step_300: 0xffb58f, step_400: 0xf4925e, step_900: 0x5c2807 },
    HueEntry { name: "amber", step_300: 0xf5c283, step_400: 0xe9a64b, step_900: 0x523302 },
    HueEntry { name: "yellow", step_300: 0xe6d288, step_400: 0xd7bd54, step_900: 0x493c01 },
    HueEntry { name: "lime", step_300: 0xbbdb95, step_400: 0x9fc768, step_900: 0x2e430a },
    HueEntry { name: "green", step_300: 0x9edaa5, step_400: 0x73c580, step_900: 0x14441f },
    HueEntry { name: "emerald", step_300: 0x91dab5, step_400: 0x5dc496, step_900: 0x02442c },
    HueEntry { name: "teal", step_300: 0x8ed8cb, step_400: 0x58c2b2, step_900: 0x02423b },
    HueEntry { name: "cyan", step_300: 0x8ad5e1, step_400: 0x51bfce, step_900: 0x014148 },
    HueEntry { name: "sky", step_300: 0x8bd0f4, step_400: 0x54b7e6, step_900: 0x013d55 },
    HueEntry { name: "blue", step_300: 0xa3c8fe, step_400: 0x74acfe, step_900: 0x163767 },
    HueEntry { name: "indigo", step_300: 0xb5c2ff, step_400: 0x93a3fe, step_900: 0x2b3267 },
    HueEntry { name: "violet", step_300: 0xc6bbfe, step_400: 0xad98fe, step_900: 0x3a2c64 },
    HueEntry { name: "purple", step_300: 0xd6b4fe, step_400: 0xc191f6, step_900: 0x44285f },
    HueEntry { name: "fuchsia", step_300: 0xebacee, step_400: 0xda88de, step_900: 0x502353 },
    HueEntry { name: "pink", step_300: 0xfaa9cf, step_400: 0xec83b7, step_900: 0x58213e },
    HueEntry { name: "rose", step_300: 0xffabb5, step_400: 0xf78192, step_900: 0x5e1f2b },
];

const GRAY_300: u32 = 0xc5c5ca;
const GRAY_400: u32 = 0xaaaab0;
const GRAY_900: u32 = 0x38383b;

/// Exact default hue cycle from `apps/zgx/ui/screens/shell/project_default.luau`.
const DEFAULT_HUES: [&str; 12] = [
    "violet", "blue", "emerald", "sky", "amber", "rose",
    "lime", "teal", "orange", "indigo", "pink", "cyan",
];

fn shared_repository(repository_id: Option<&str>) -> Option<&str> {
    repository_id.filter(|r| !r.is_empty() && !r.starts_with("local:"))
}

/// Canonical cross-device project seed matching desktop's `project_default.key`.
pub fn project_seed(space: &Space) -> String {
    match shared_repository(space.repository_id.as_deref()) {
        Some(identity) => format!("repo:{identity}"),
        None => space.id.clone(),
    }
}

/// Deterministic default hue name matching desktop's `project_default.hue_of`.
pub fn default_hue_of(key: &str) -> &'static str {
    let mut n: u32 = 0;
    for b in key.bytes() {
        n = (n * 31 + u32::from(b)) % 9973;
    }
    DEFAULT_HUES[(n as usize) % DEFAULT_HUES.len()]
}

/// Default hue name for a project matching desktop's `project_default.hue`.
pub fn project_default_hue(space: &Space) -> &'static str {
    let key = shared_repository(space.repository_id.as_deref()).unwrap_or(space.id.as_str());
    default_hue_of(key)
}

fn fnv1a_prefixed(prefix: &[u8], seed: &[u8]) -> u32 {
    let mut h: u32 = 2_166_136_261;
    for &b in prefix.iter().chain(seed.iter()) {
        h ^= u32::from(b);
        h = h.wrapping_mul(16_777_619);
    }
    h
}

#[inline]
fn lcg_next(state: u32) -> u32 {
    state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223)
}

/// Compute the deterministic 3×3 Truchet tile for a seed and optional Zeronium hue name.
pub fn truchet_tile(seed: &str, hue: Option<&str>) -> TruchetTile {
    let mut state = fnv1a_prefixed(b"truchet:", seed.as_bytes());
    state = lcg_next(state);
    let fallback_idx = ((u64::from(state) * (WHEEL.len() as u64)) >> 32) as usize;

    let mut mask: u16 = 0;
    for idx in 0..(TRUCHET_GRID * TRUCHET_GRID) {
        state = lcg_next(state);
        if state < 0x8000_0000 {
            mask |= 1u16 << idx;
        }
    }

    let (bg, primary, secondary) = if hue == Some("gray") {
        (GRAY_900, GRAY_400, GRAY_300)
    } else {
        let base = hue
            .and_then(|h| WHEEL.iter().position(|e| e.name == h))
            .unwrap_or(fallback_idx);
        let h0 = WHEEL[base];
        let h1 = WHEEL[(base + 2) % WHEEL.len()];
        (h0.step_900, h0.step_400, h1.step_300)
    };

    TruchetTile { mask, bg, primary, secondary }
}

/// Compute the Truchet tile for a space, honoring synced icon hues and shared repository identity.
pub fn project_truchet_tile(space: &Space, representative: &Space) -> TruchetTile {
    let seed = project_seed(space);
    let hue = space
        .icon
        .as_ref()
        .and_then(|i| i.hue.as_deref())
        .or_else(|| representative.icon.as_ref().and_then(|i| i.hue.as_deref()))
        .unwrap_or_else(|| project_default_hue(space));
    truchet_tile(&seed, Some(hue))
}

#[cfg(test)]
mod tests {
    use chrono::Utc;

    use super::*;
    use crate::SpaceIcon;

    fn space(id: &str, repository_id: Option<&str>, hue: Option<&str>) -> Space {
        Space {
            id: id.to_owned(),
            device_id: "dev".to_owned(),
            path: format!("/code/{id}"),
            name: Some(id.to_owned()),
            git_detected: repository_id.is_some(),
            git_checked_at: None,
            checkout_id: None,
            repository_id: repository_id.map(str::to_owned),
            github_repo: None,
            icon: hue.map(|h| SpaceIcon { emoji: None, image: None, hue: Some(h.to_owned()) }),
            created_at: Utc::now(),
            kind: Default::default(),
        }
    }

    #[test]
    fn truchet_tile_is_deterministic_and_9_bit() {
        let a = truchet_tile("zeronium", None);
        let b = truchet_tile("zeronium", None);
        assert_eq!(a, b);
        assert!(a.mask < 512);
    }

    #[test]
    fn shared_repo_clones_produce_identical_tiles() {
        let mac = space("space-mac", Some("commit:abc123"), None);
        let linux = space("space-linux", Some("commit:abc123"), None);
        assert_eq!(project_seed(&mac), "repo:commit:abc123");
        assert_eq!(project_seed(&mac), project_seed(&linux));
        assert_eq!(project_truchet_tile(&mac, &mac), project_truchet_tile(&linux, &mac));
    }

    #[test]
    fn local_repos_and_plain_folders_keep_distinct_seeds() {
        let a = space("s1", Some("local:xyz"), None);
        let b = space("s2", Some("local:xyz"), None);
        assert_eq!(project_seed(&a), "s1");
        assert_eq!(project_seed(&b), "s2");
        assert_ne!(project_truchet_tile(&a, &a), project_truchet_tile(&b, &b));
    }

    #[test]
    fn explicit_hue_recolors_without_changing_weave() {
        let base = truchet_tile("repo:commit:abc123", Some("violet"));
        let amber = truchet_tile("repo:commit:abc123", Some("amber"));
        assert_eq!(base.mask, amber.mask);
        assert_ne!(base.bg, amber.bg);
        assert_eq!(amber.bg, 0x523302);
        assert_eq!(amber.primary, 0xe9a64b);
        assert_eq!(amber.secondary, 0xbbdb95); // lime.300 (+2 from amber)
    }

    #[test]
    fn gray_hue_uses_neutral_tones() {
        let t = truchet_tile("zeronium", Some("gray"));
        assert_eq!(t.bg, GRAY_900);
        assert_eq!(t.primary, GRAY_400);
        assert_eq!(t.secondary, GRAY_300);
    }

    #[test]
    fn representative_icon_hue_propagates_to_clones() {
        let rep = space("s1", Some("commit:same"), Some("teal"));
        let clone = space("s2", Some("commit:same"), None);
        assert_eq!(project_truchet_tile(&clone, &rep), project_truchet_tile(&rep, &rep));
        assert_eq!(project_truchet_tile(&clone, &rep).bg, 0x02423b);
    }

    #[test]
    fn known_vectors_for_cross_platform_parity() {
        // Verified identically in apps/zgx/ui/tests/truchet_tile.test.luau.
        let z = truchet_tile("zeronium", None);
        let api = truchet_tile("api", Some("blue"));
        let repo = truchet_tile("repo:commit:abc", Some(default_hue_of("commit:abc")));
        assert_eq!(z, TruchetTile { mask: 0x010a, bg: 0x02423b, primary: 0x58c2b2, secondary: 0x8bd0f4 });
        assert_eq!(api, TruchetTile { mask: 0x00c1, bg: 0x163767, primary: 0x74acfe, secondary: 0xc6bbfe });
        assert_eq!(default_hue_of("commit:abc"), "violet");
        assert_eq!(repo, TruchetTile { mask: 0x00f7, bg: 0x3a2c64, primary: 0xad98fe, secondary: 0xebacee });
    }
}
