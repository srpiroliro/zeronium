# On-Device Voice-Note Transcription for iOS (Record → Local STT → Composer)

- **Date researched:** 2026-12-14
- **Status:** Research and proposal only. Nothing is implemented, and the open questions at the end still need answers.
- **Scope / question answered:** Which local English speech-to-text engine should the iOS app use to turn a recorded voice note (seconds to several minutes) into composer text, given that the phone is a thin relay where **transcription is the only heavy on-device work allowed**? Priorities: speed (a 30 s clip in well under 1–2 s), energy (Neural Engine first, no always-on model, unload after use), technical vocabulary, fully on-device, no accounts or servers.
- **Where it belongs (triage per `CLAUDE.md` §2):** **Core codebase, `apps/ios/`.** Plugins do not run on iOS. The engine is a Swift/Core ML package used directly from the app. Nothing has to go through `crates/mobile` (see "Integration path").

## Sources inspected (versions as of 2026-12-14)

| Source | Version / SHA | License | Notes |
| --- | --- | --- | --- |
| iOS SDK `Speech.framework` swiftinterface + ObjC headers | iPhoneOS 27.2 SDK (Xcode 27.2, build 27B52), read on the `imperium` Mac | Apple SDK | Exact API surface of `SpeechAnalyzer`, `SpeechTranscriber`, `DictationTranscriber`, `AnalysisContext`, and `AssetInventory`, including the iOS 27 additions |
| [FluidInference/FluidAudio](https://github.com/FluidInference/FluidAudio) | `e2097ea` (v0.18.7, 2026-12-12) | Apache-2.0 (code); models CC-BY-4.0 / Apache-2.0 / NVIDIA OML per model | `Documentation/Benchmarks.md`, `Documentation/ASR/CustomVocabulary.md`, `Documentation/ASR/EncoderComputePlacement.md`, `Package.swift` (iOS 17+) |
| [argmaxinc/argmax-oss-swift](https://github.com/argmaxinc/argmax-oss-swift) (formerly WhisperKit) | `6c1647b` (v1.1.1) | MIT | Custom vocabulary, streaming, and the Parakeet port are in the paid **Pro** SDK only ([open vs Pro](https://app.argmaxinc.com/docs/wiki/open-source-vs-pro-sdk)) |
| [handy-computer/transcribe.cpp](https://github.com/handy-computer/transcribe.cpp) / `transcribe-cpp` crate | Desktop pins `=0.4.2` (`crates/voice/Cargo.toml`); latest 0.6.0 (2026-12-07) | MIT | Read from the 0.4.2 source in the local cargo registry: ggml-based (Metal/CPU), **no Core ML or Neural Engine**. `RunOptions::vocabulary` is honored only by families that set `TRANSCRIBE_FEATURE_VOCABULARY` (whisper, granite, qwen3_asr, funasr_nano, moss in 0.4.2). Upstream docs describe Parakeet TDT phrase boosting in newer releases. |
| [ggml-org/whisper.cpp](https://github.com/ggml-org/whisper.cpp) | v1.9.5 (2026-10-06) | MIT | Core ML encoder on the Neural Engine + Metal decoder; Parakeet added in v1.9.0 |
| [k2-fsa/sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) | 2.0.4 (2026-12-09) | Apache-2.0 | Runs on the CPU in practice; transducer hotwords |
| [moonshine-ai/moonshine](https://github.com/moonshine-ai/moonshine) | `d8d8fa29` | MIT (streaming/English models) | ONNX Runtime on the CPU; `keyterms` biasing |
| [HF Open ASR Leaderboard](https://huggingface.co/spaces/hf-audio/open_asr_leaderboard) | v1.19.0 (12-12-2026, space `219dc8a0`) | — | English average WER plus the new **VoiceCodeBench** entity-match (EM) score for CLI flags, paths, and commands ([blog](https://huggingface.co/blog/voice-code-bench)) |
| iPhone measurements | [lucharo/voice2text#52](https://github.com/lucharo/voice2text/issues/52) (2026-10-27/30), [FluidAudio#1179](https://github.com/FluidInference/FluidAudio/issues/1179) (2026-11/12), [Argmax WhisperKit evals](https://huggingface.co/datasets/argmaxinc/whisperkit-evals-dataset), [Argmax iPhone 17 benchmarks](https://www.argmaxinc.com/blog/iphone-17-on-device-inference-benchmarks) | — | The only **measured** iPhone numbers found (see below) |
| Apple STT benchmarks | [Argmax: Apple and Argmax](https://www.argmaxinc.com/blog/apple-and-argmax), [Argmax OpenBench](https://github.com/argmaxinc/OpenBench/blob/main/BENCHMARKS.md), [Lyonesse](https://lyonesse.app/blog/apple-speech-api-benchmark.html), [MacStories](https://www.macstories.net/stories/hands-on-how-apples-new-speech-apis-outpace-whisper-for-lightning-fast-transcription/), [FoxTake (dev.to)](https://dev.to/deskfox/on-device-video-captions-with-speechanalyzer-on-ios-26-what-worked-and-what-didnt-2g65) | — | `SpeechTranscriber` accuracy, speed, and vocabulary behavior |

---

## Baseline in `zeronium`

- **Desktop dictation** (`crates/voice/`): `transcribe-cpp =0.4.2` with Metal on macOS. The models are pinned by revision, size, and SHA-256 in `crates/voice/models.json`: **Parakeet Ultra Q8_0 GGUF (740 MB, ~1.15 GB RAM)**, a Moondream post-train of Parakeet TDT 0.6B v3 (CC-BY-4.0), and Cohere Transcribe 03-2026 Q5_K_M (1.77 GB). Attribution is in `crates/voice/NOTICE.md`. Models load on demand and release after use (`keep_ready`, `release_models`, `unload`).
- **iOS live voice call** (`apps/ios/Zeronium/Voice/`, `ZeroniumLiveActivity/`, `crates/mobile/src/client_ffi/voice.rs` → `crates/voice-session`):
  - The phone streams microphone audio over WebRTC (`CodexVoicePeer`, `NativeVoiceMedia`) to a desktop host, which relays it to **OpenAI realtime through the ChatGPT account signed in to Codex there**. That is cloud speech, not local.
  - Entry points:
    - a waveform bar item (`Session/SessionViewController.swift` `VoiceBarItem`, `Shell/SplitRootController.swift`, `Shell/MainTabController.swift` "Talk to Codex")
    - Settings → Voice (`Shell/MoreViewController.swift`, `Voice/VoiceViewController.swift`)
    - a Live Activity
  - `Info.plist` declares `UIBackgroundModes: audio`. `NSMicrophoneUsageDescription` currently describes only the cloud call.
- **iOS composer** (`apps/ios/Zeronium/Composer/ComposerBar.swift`):
  - A glass capsule (compact) that becomes a card (focused): `attachButton` (+) on the left, `textView`, `actionButton` (send / queue / stop with a steer menu) on the right, and a chip toolbar in card mode.
  - `SessionViewController.appendToComposer(_:)` already appends text and saves the draft (`Drafts`).
  - `composer.mentionSearch` → `source.searchFiles(q)` can list a project's file names, which can feed the vocabulary.
- **Already available with zero work:** the iOS keyboard's own dictation mic, which runs on-device for English on recent iPhones. It needs the keyboard to be up and has no custom vocabulary or Zeronium-specific flow, but it is the baseline any new feature has to beat.

---

## Candidate comparison

Notes on the numbers:
- **WER** is the Open ASR Leaderboard v1.19.0 English average unless noted. The leaderboard no longer reports LibriSpeech, so LibriSpeech test-clean (LS-clean) figures are the vendors' own.
- **EM** is the VoiceCodeBench entity-match score, the best public proxy for agent prompts full of flags, paths, and identifiers.
- **Speed** is **measured on an iPhone** only where it says so; everything else is a Mac figure or an estimate.

| Option | WER / EM | iPhone speed & compute | Download / RAM | Punct. & caps | Vocabulary biasing | Streaming | Long audio | License | Maturity | Integration |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| **A. FluidAudio + Parakeet TDT 0.6B v2 (English)** | 6.93 / **85.7**; LS-clean 2.1% | ANE. No published iPhone RTFx for v2 itself. Sibling v3 **measured on iPhone 16 Pro (ANE): 70× realtime, 0.105 s median / 0.236 s p90 wait**, about 35% slower once the phone ran hot (voice2text#52). Encoder cold compile 3.4 s on iPhone 16 Pro Max (4.4 s on iPhone 13), then a 162 ms warm load (FluidAudio `Benchmarks.md`); one app saw a 16 s first load. Estimated 30 s clip ≈ 0.3–0.5 s | ~465 MB; +97.5 MB optional CTC-110M for vocabulary; app footprint ~36 MB measured (ANE memory not counted) | Yes | **Yes:** CTC word-spotting + rescoring with aliases (`CustomVocabulary.md`). Keyword recall on earnings22-KWS 0.47 → 0.85 (OpenBench). Needs threshold tuning (defaults can swap in wrong terms). Combined path ~26× on a Mac | Not v2 (batch, 15 s windows); sibling EOU-120M / Unified models stream | Built in: pause-aware 15 s chunking | Apache-2.0 code, CC-BY-4.0 model | High: very active (24 tags since May 2026), many shipping apps | SPM, Swift-only, iOS 17+ |
| A′. FluidAudio + **Parakeet Ultra** (same weights family as desktop) | **6.56** / 84.4; LS-clean 2.13% | ANE, same speed as v3 | ~630 MB | Yes | Yes (CTC or the v3-family built-in `setCustomVocabulary`) | No | Same | CC-BY-4.0 | New (Sep 2026); FluidAudio's pick for new apps | Same |
| A″. FluidAudio + Parakeet TDT-CTC 110M | n/a; LS-clean 3.01% | **Measured, iPhone 16 ANE: 27 s clip in 294 ms (≈92×), 25 MB peak footprint**; CPU ≈45× (FluidAudio#1179) | ~217 MB | Yes | Built-in CTC head (beta) | No | Same | CC-BY-4.0 | Medium | Same |
| **B. Apple `SpeechTranscriber` (`SpeechAnalyzer`, iOS 26)** | Not on the leaderboard. earnings22 subset 14.0% vs Parakeet v2 11.7% (Argmax, M4); LS-clean 2.12% / other 4.56% (Lyonesse, M2 Pro); earnings22-keywords keyword recall 0.39, no boosting possible (OpenBench) | ANE + CPU (Argmax), **out of process** (Apple). ≈70× on a Mac; iPhone A14: 46.8 s Mandarin clip in 0.86 s (FoxTake). One report of a long podcast running only 4.6–6.2× and the phone getting very hot (Spurlock) | **0 MB in the app**: system-managed asset via `AssetInventory`, shared between apps and updated by the OS. English size unverified (Japanese 130 MB) | Yes (no toggle; `TranscriptionOption` only has `.etiquetteReplacements`) | **No.** `AnalysisContext.contextualStrings` is documented for `DictationTranscriber` only, and testers saw no effect on `SpeechTranscriber`. Still true in the iOS 27.2 SDK | Yes: `.volatileResults` / `.fastResults`, `progressiveTranscription` preset | Designed for long-form; file input via `analyzeSequence(from: AVAudioFile)` | Apple (free) | System API; `isAvailable` false on older devices (e.g. iPhone 11 / SE 2) and in the Simulator | Native, about 50 lines of Swift |
| C. Apple `DictationTranscriber` / legacy `SFSpeechRecognizer` (on-device) | LS-clean 9.02% / other 16.25% on-device (Lyonesse, legacy); earnings22-keywords WER 28.4% (OpenBench) | About 3× slower than `SpeechTranscriber` (2.74 s vs 0.86 s, FoxTake) | System | `.punctuation` option | **Yes:** `contextualStrings` (≤100 phrases of 1–2 words) and `customizedLanguage(modelConfiguration:)` with `SFCustomLanguageModelData` (X-SAMPA pronunciations, templates) | Yes | Presets up to `.longDictation` | Apple | `SFSpeechRecognizer` is filed under "Legacy" | Native |
| D. `transcribe-cpp` on iOS (reuse `crates/voice`) | Parakeet v2 Q4_K_M LS-clean 1.72% (475 MB); Ultra Q4_K_M 1.82% (486 MB) | **Metal GPU / CPU, no ANE.** No iPhone numbers. M4 Max Metal: 35 s clip in 142 ms; CPU 987 ms. Argmax measured ANE **4.3× faster than GPU** for Parakeet v3 on iPhone 16 Pro | 475–740 MB; ~1.15 GB RAM for the desktop Q8 | Yes | Phrase boost for Parakeet TDT in newer upstream (not in pinned 0.4.2's Parakeet family); offline only | Some families | Yes | MIT; models CC-BY | Very active (0.6.0) | Rust: link into `crates/mobile` (grows the static lib with ggml+Metal; no `aarch64-apple-ios` CI upstream) or the upstream Swift xcframework |
| E. WhisperKit OSS (large-v3-turbo `_626MB`, small.en, base.en) | turbo 8.75 / 85.8 | **Measured, iPhone 16 Pro (ANE):** turbo ≈ 2.2 s per ~26 s clip (≈12×), first load 67 s; small.en 1.12 s, base.en 0.42 s | 627 / 487 / 147 MB | Yes | OSS: prompt tokens only. Pro (paid): keyword boosting | Pro only | Yes | MIT; Pro is $/device/month | High | SPM |
| F. whisper.cpp (+Core ML encoder) | Whisper-class | ANE encoder + Metal decoder; a report of turbo's Core ML encoder failing to compile on an iPhone 17 Pro Max. The faster ANEForge path likely uses private APIs (App Store risk; inference, not confirmed) | 60–550 MB | Yes | `initial_prompt` | Chunked | Yes | MIT | Active (1.9.5) | xcframework or Rust |
| G. sherpa-onnx (Parakeet/Zipformer) | Model-dependent | **CPU** (its Core ML provider was slower and used more memory) | ~600 MB int8 | Model-dependent | Transducer hotwords via `modified_beam_search`; TDT beam search fixed only after 2.0.1 | Yes | Yes | Apache-2.0 | Very active | xcframework or Rust `-sys` |
| H. Moonshine v2 streaming (Medium 245M) | ~6.65% (vendor; dropped from the current leaderboard); LS-clean 2.58% | **CPU only** (ONNX Runtime); 174 ms update latency on an A16 iPad | ~200–300 MB | Yes | `keyterms` / context prefix-tree boost | **Yes, native** | Yes | MIT | Active (v0.1.6) | SPM `moonshine-swift` |
| I. Kyutai STT 1B / 2.6B | — | MLX on the **GPU**; "works" on iPhone 16 Pro via moshi-swift (stale) | ~2.4 GB bf16 (1B) | Yes | No | Native | Yes | CC-BY-4.0 | Repo idle since 2026-01 | MLX Swift |
| Watch list | **Cohere Transcribe 2.0 Nano** (450M): 5.77 / 86.6, the best on both. Apache-2.0, FluidAudio port ~505 MB (released 2026-12-07, a week old). No vocabulary biasing found; untested on iPhone. **Nemotron Unified ASR int8:** chosen by voice2text after their iPhone test (2.83% on their grid, streams natively), but its int8 encoder fails to load on A16 (FluidAudio#828) and it uses an NVIDIA license. **Voxtral Mini 4B Realtime, Canary, Granite Speech 2B:** too big, or no iPhone port. | | | | | | | | | |

### What the data says

1. **The Neural Engine is the energy and speed winner on iPhone,** and only Core ML engines reach it: FluidAudio, WhisperKit, Apple Speech, and the whisper.cpp encoder. ggml (transcribe-cpp, whisper.cpp's decoder), ONNX Runtime (sherpa-onnx, Moonshine), and MLX (Kyutai) run on the GPU or CPU. That rules out reusing `transcribe-cpp` as the primary path even though it would share code with desktop.
2. **Parakeet on the ANE meets the speed target comfortably.** The measured iPhone 16 Pro figure is 0.1–0.25 s per clip (70×), so a 30 s note takes about 0.4 s and a 5-minute note about 4–5 s. Whisper large-v3-turbo on the ANE is about 6× slower.
3. **Technical vocabulary separates the field.**
   - Parakeet v2 has the best code-entity score among small models (EM 85.7), and FluidAudio adds open, on-device vocabulary boosting (recall 0.47 → 0.85).
   - Apple's fast model (`SpeechTranscriber`) has **no** biasing. The API that does (`DictationTranscriber`) runs the older, much less accurate model.
   - In WhisperKit, biasing beyond prompt tokens is paid-only.
4. **Apple `SpeechTranscriber` has a unique advantage:** nothing to download or ship, the model runs outside the app's memory, and Apple maintains it. That makes it the natural fallback and a possible "no-download" mode.

---

## Decision (2026-12-14)

The person asked for **the lightest model available**, so the shipped engine is Apple's `SpeechAnalyzer` + `SpeechTranscriber` (en-US), falling back to `DictationTranscriber` on devices that lack `SpeechTranscriber`. It adds no package or download to the app, the model runs out of process, and it is loaded only while a finished note is transcribed. Other choices made for v1:
- tap to record, tap ✓ to stop, ✕ to discard
- the transcript goes into the composer for review and is never auto-sent
- the live voice call is kept as is

The analyzer does not convert file audio itself; `analyzeSequence(from: AVAudioFile)` fails with "Audio format is not supported". The recording is therefore converted in one-second chunks to `SpeechAnalyzer.bestAvailableAudioFormat(compatibleWith:)`. No speech-recognition authorization prompt is requested; `NSSpeechRecognitionUsageDescription` is present anyway. See `features.md` and `DIV-013`.

FluidAudio + Parakeet below remains the upgrade path if jargon accuracy proves to be a problem in daily use.

## Recommendation (research, before the decision)

**Primary: FluidAudio (SPM, Apache-2.0) with Parakeet TDT 0.6B v2 Core ML (English, CC-BY-4.0) on the Neural Engine.**
- It does batch transcription when recording stops.
- It loads on demand and unloads right after.
- An optional CTC custom-vocabulary pass gets its terms from the active project (file names via `searchFiles`, the project and harness names) plus a user-editable list.

**Before locking the model in, run a short on-device bake-off on the person's own iPhone:**
- Candidates: v2 vs **Parakeet Ultra** (A′, the same weights family the desktop already ships; better average WER, slightly worse EM; ~630 MB) vs `SpeechTranscriber`.
- Test set: about 30 real voice notes full of code terms.
- Measure: wall time, edits needed, and energy (Xcode energy gauge / MetricKit).
- Choosing Ultra would give phone and desktop the same transcript style.

Why the primary wins:
- It is the only option with **measured** sub-second iPhone results on the ANE.
- It has the best code-term accuracy among models that fit on a phone.
- It is the only open-source on-device engine with real vocabulary boosting.
- Its package handles chunking, VAD, and model download.
- It is pure Swift/Core ML, so it adds no work to the Rust mobile core that the battery effort is slimming down.

**Fallback: Apple `SpeechTranscriber` via `SpeechAnalyzer`.**
- It needs zero download and zero app memory, is Apple-maintained, and is fast enough (≈70×).
- Its weaknesses are no vocabulary biasing and lower accuracy on jargon. To soften them, add a cheap post-pass on the text: a case-insensitive fuzzy replace of near-misses against the same project term list.
- Use it on its own if the person rejects a ~0.5 GB download, or as the automatic engine while the Parakeet model is still downloading or compiling on first run.

**Not recommended for iOS:**
- `transcribe-cpp`: GPU only, no iPhone measurements, grows the Rust core. Keep it on desktop.
- WhisperKit OSS: slower, and vocabulary boosting is paid.
- whisper.cpp, sherpa-onnx, Moonshine, Kyutai: not on the ANE or too heavy.
- Moonshine is the one to revisit if live partial text while recording becomes a must-have and running on the CPU is acceptable.

---

## Implementation sketch (for discussion, not decided)

### Integration path
- Put a new `apps/ios/Zeronium/Dictation/` folder in the app:
  - `DictationController`: owns record → transcribe → deliver.
  - `DictationModelStore`: download, verify, status, delete.
  - `DictationVocabulary`: term list.
  - `DictationEngine` protocol with `ParakeetEngine` (FluidAudio) and `AppleSpeechEngine` (`SpeechAnalyzer`).
- Add FluidAudio as a Swift package dependency of the `Zeronium` target only, with ASR-only package traits so diarization and TTS stay out of the build. No UniFFI or `crates/mobile` changes; the Rust core stays untouched.
- `crates/voice` stays desktop-only. Optionally, share only the *idea* of `models.json`: pin the Core ML model repository revision and per-file SHA-256 in a small JSON in the app bundle, and verify on download like `crates/voice` does.
- Credit the CC-BY-4.0 models in the app's acknowledgements, mirroring `crates/voice/NOTICE.md`.

### Record button in `ComposerBar.swift`

Today the bar is `attachButton | textView | actionButton`, and `actionButton` switches between send, queue, and stop.

| Option | Description | Trade-off |
| --- | --- | --- |
| **1. Dedicated mic button next to `actionButton`** | A `micButton` (`mic` / `waveform`) sits just left of `actionButton` in the compact capsule and in the card toolbar. | Always reachable, even while an agent runs (when `actionButton` is a stop button). Costs about 40 pt of text width. |
| 2. Mic replaces send when the composer is empty (ChatGPT / WhatsApp pattern) | `refreshAction` gains a `.record` state when `!hasContent && !running`. | Saves space, but disappears while `running` (empty ⇒ stop), which is exactly when you'd want to queue or steer by voice. |
| 3. Long-press the send button | Hidden gesture. | Not discoverable; conflicts with the queue/steer menu. |

**Gestures** (either or both): tap toggles recording (tap again to stop); press and hold records, release stops, and sliding left cancels.

**While recording**, the capsule turns into a recording strip:
- a live level meter (from the recorder's metering, no model running)
- elapsed time
- ✕ cancel and ✓ stop
- haptics on start and stop

Then a short "Transcribing…" state (placeholder text plus a spinner in place of the mic).

**Placement beyond `SessionViewController`:** the new-session canvas composer and question panels (`QuestionPanel.swift` free-text) are natural later targets.

UI changes need `scripts/ui-snap.sh` only for desktop; on iOS, verify with the existing UI tests (`SessionFlowTests`) and a manual device run.

### Recording format
- **`AVAudioRecorder`** writes **16 kHz mono 16-bit linear PCM (`.wav`/`.caf`)** to the app's temporary directory.
  - That is what Parakeet consumes, so there is no resampling.
  - Size: about 32 KB/s, so ~1 MB for 30 s and ~10 MB for 5 minutes.
  - Built-in metering drives the level meter cheaply.
  - The file survives a crash or interruption, so transcription can retry.
- **Audio session:** `.record` (or `.playAndRecord` with `.duckOthers` if the person wants music to keep playing), activated only while recording. Deactivate it with `.notifyOthersOnDeactivation` afterwards.
- **Interruptions:** handle calls and Siri by stopping, then transcribing what was captured.
- **Live voice call:** refuse to record while one is active.
- **Alternative:** an `AVAudioEngine` input tap with an `AVAudioConverter` to 16 kHz Float32 in memory. This is only needed for the "progressive" option below.

### Transcription flow and long clips
- **Default (batch):** on stop, load the model (~160 ms warm), transcribe the file (FluidAudio chunks it into ~15 s windows at pauses), deliver the text, then unload.
  - About 0.4 s for 30 s and about 4–5 s for 5 minutes on an iPhone 16 Pro.
  - Long clips show determinate progress.
- **Option: progressive chunking.** While recording, transcribe each finished ~15 s window as soon as it closes.
  - The same total compute, done earlier, so after a 5-minute note only the last window remains when you stop (sub-second), and partial text can appear as you talk.
  - Costs: the model stays loaded for the whole recording, and the code is somewhat more complex. Disable it in Low Power Mode.
- **Option: live preview via Apple.** Run `SpeechTranscriber` with `.volatileResults` during recording just to show text, then replace it with the Parakeet result.
  - This runs two models, so it uses more energy. Not recommended given the battery constraint.

### Text into the composer
- Insert at the cursor if the text view is focused; otherwise append through the existing `SessionViewController.appendToComposer(_:)`, which already saves the draft. Then focus the composer so the text can be edited.
- **Optional auto-send setting:** call the composer's normal send path with the current `preferredDelivery`, so queue and steer behave exactly as typed messages do.
- **Optional `@`-mention conversion:** spoken "at foo dot swift" → mention token. Leave this out of v1.

### Vocabulary
FluidAudio's CTC rescoring takes a bounded term list with aliases. Build it per recording from:
1. the active project's name, branch, and harness or agent names (composer chips)
2. the most recently mentioned and touched file names (`searchFiles`, recent transcript paths), capped
3. a user list in Settings with aliases (e.g. `kubectl` ← "cube control", `zgx` ← "Z G X")

Use a conservative similarity threshold (~0.8, per a downstream fix in Flow PR #2) to avoid wrong swaps. The same list drives the fuzzy post-pass when the Apple fallback is in use.

### Model download and management
- **Settings → new "Dictation" section** (`Shell/MoreViewController.swift`):
  - On/off toggle
  - Engine: "Parakeet (best, ~465 MB download)" or "Apple (no download)"
  - Status: not downloaded / downloading x% / compiling / ready, with size on disk
  - Delete model
  - Vocabulary list
  - Auto-send toggle
  - Keep recordings toggle
- **First-run download:**
  - Triggered from Settings, or by the first mic tap with a confirmation showing the size.
  - Uses a background `URLSession` download from the pinned Hugging Face revision, Wi-Fi only by default, verified by SHA-256.
  - Stored in Application Support with `isExcludedFromBackup`.
  - Right after the download, warm up once (the one-time ANE compile of 3–16 s) while the app is in the foreground, so the first real note is fast.
  - The compile cache can be purged after an OS update; treat a slow first load as normal.
- **Apple engine:** `AssetInventory.status(forModules:)` → `assetInstallationRequest(supporting:)` → `downloadAndInstall()`; the system owns the files.

### Energy safeguards
- **Never preload at launch, and nothing runs while idle.** Load on mic tap, in parallel with recording, so the model is ready at stop.
- **Unload** after a short idle grace (e.g. 30–60 s, for quick follow-up notes), immediately on memory warning or backgrounding, and through `SpeechModels.endRetention()` / `.whileInUse` retention for the Apple engine.
- **Compute units:** force `.cpuAndNeuralEngine` (FluidAudio's default); never `.all`/GPU.
- **Clip length:** hard cap, e.g. 10 minutes, with a warning near the limit.
- **Thermal state:** check `ProcessInfo.thermalState`. At `.serious` or `.critical`, still transcribe (the person asked for it) but turn off progressive mode and show a "phone is hot" hint. In Low Power Mode, batch only.
- **Background:** don't transcribe there. If the app backgrounds mid-transcription, use `beginBackgroundTask` for the short remainder; otherwise finish on the next foreground (the audio file is kept until delivered). Recording in the background needs the `audio` background mode, which already exists for calls.
- **Measure before shipping:** MetricKit/Instruments energy on a 5-minute note, compared against the same note with the Apple engine.

### `Info.plist`
- `NSMicrophoneUsageDescription` must be rewritten. Today it says audio goes to OpenAI, which is false for local dictation.
- `SpeechAnalyzer` doesn't need `NSSpeechRecognitionUsageDescription`: Apple's authorization flow covers `SFSpeechRecognizer`/server only (confirmed on macOS by one project; verify on iOS).
- FluidAudio needs no extra keys.

### What happens to the live voice-call feature (options for the person)

| Option | What it means | Notes |
| --- | --- | --- |
| **Keep as is** | Both features coexist. | The bar item ("Talk to Codex"), Settings → Voice, and the Live Activity stay. Two different mic entry points may confuse. |
| **Hide behind a setting** | A "Voice calls (Codex realtime)" toggle, off by default. When off, hide the bar items (`VoiceBarItem`, `MainTabController.voiceItem`) and the Voice settings row. | Cheap and reversible. The code and its upstream-merge surface stay. |
| **Remove** | Delete `apps/ios/Zeronium/Voice/` (except anything dictation reuses, like `Sounds`), `ZeroniumLiveActivity/`, `ZeroniumShared/` voice intents, the WebRTC dependency, `crates/mobile/src/client_ffi/voice.rs`, and the mobile dependency on `crates/voice-session`. Possibly drop `UIBackgroundModes: audio` unless background recording is wanted. | Smallest app and Rust core, and it fits the thin-relay and battery goal. It is also the only cloud-audio path on the phone. It would be a new `DIV-XXX` (upstream keeps the call), with upstream voice-call commits `SKIP`ped for iOS. Desktop voice is unaffected. |

---

## Open questions for the person
1. **Auto-send or review first?** Should the transcript land in the composer for editing (default proposal), be sent immediately, or follow a per-gesture rule (e.g. hold-to-talk sends, tap-to-toggle reviews)?
2. **Hold-to-talk, tap-to-toggle, or both?** And should sliding to cancel be included?
3. **Mic placement:** a dedicated button next to send (works while an agent runs), or a mic that replaces send when the composer is empty?
4. **Keep the audio?** Delete after successful transcription (default proposal), keep the last N for re-transcription, or attach the audio to the message?
5. **Model download budget:** is ~465 MB (v2) or ~630 MB (Ultra, matches desktop) acceptable, plus ~100 MB for vocabulary boosting? Or start with Apple's no-download engine and make Parakeet opt-in?
6. **Live text while recording:** is a live preview worth extra energy (progressive chunking), or is text-after-stop enough?
7. **Vocabulary sources:** may the app use project file names and recent transcript terms automatically, or only a hand-maintained list?
8. **Live voice call:** keep, hide behind a setting, or remove (and record that as a fork divergence)?
9. **Maximum clip length:** is a cap of about 10 minutes fine?
10. **Where else should dictation appear?** The new-session canvas, question free-text answers, side chats?

## Takeaways mapped to `zeronium`
- **Adopt:**
  - FluidAudio's Core ML Parakeet pipeline (ANE, chunking, CTC vocabulary boosting) as a Swift dependency of `apps/ios`.
  - `crates/voice`'s pinning and verification discipline (revision + SHA-256) and its load-on-demand / release-after-use lifecycle.
  - Apple `SpeechAnalyzer` as the zero-download fallback.
- **Leave behind:**
  - `transcribe-cpp`/ggml on iOS (GPU only).
  - Paid Argmax Pro features.
  - Always-on or streaming models running for the whole recording by default.
  - Any cloud STT, including the current call's OpenAI path.
- **Doc updates once a direction is approved:** a `docs/zeronium/features.md` row (Mobile Clients: "On-device voice-note dictation (iOS)"). If the voice call is hidden or removed, update the `Voice dictation & audio stack` row and add a `DIV-XXX` to `docs/zeronium/differences.md`.
