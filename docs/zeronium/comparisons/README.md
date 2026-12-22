# Project Comparisons & Prior-Art Findings

This folder stores durable, distilled comparisons between `zeronium` and other ADEs, protocols, libraries, and open-source tools (produced via the `prior-art-research` skill or manual research).

Keeping comparison notes here lets future sessions jump directly to validated architectural insights without re-cloning or re-analyzing the same external repos.

## Naming & Metadata Conventions

- **Filename:** `<topic-or-project>.md` (e.g., `t3code-tailscale.md`, `remote-transport-options.md`)
- **Required header metadata:**
  - Date researched
  - Source repository URL(s) + exact commit SHA(s) or crate version(s) + license(s)
  - Scope / question answered
  - Concrete takeaways mapped to `zeronium` crates/docs (what to adopt vs. what to leave behind)

## Index

- [Direct Multi-Route P2P Remote Connectivity (`remote-p2p-architecture.md`)](./remote-p2p-architecture.md) — Audit of Zeron Cloud/Edge removal seams, source-verified analysis of `t3code@e036e0ae` multi-route/Tailscale & performance bottlenecks, multi-source transport comparison (`quinn` mTLS QUIC + TCP/TLS fallback vs. WS/Serve/`iroh`/`tsnet`/SSH), and chosen `crates/peer` architecture.
- [On-Device Voice-Note Transcription for iOS (`ios-voice-transcription.md`)](./ios-voice-transcription.md) — Late-2026 survey of local English STT on iPhone (Apple `SpeechAnalyzer`/`SpeechTranscriber`/`DictationTranscriber`, FluidAudio Parakeet on the ANE, WhisperKit, `transcribe-cpp`, whisper.cpp, sherpa-onnx, Moonshine, Kyutai) with measured iPhone speeds, VoiceCodeBench accuracy and vocabulary biasing. Recommends FluidAudio + Parakeet TDT v2 with Apple `SpeechTranscriber` as fallback, plus a composer record-button sketch and options for the live voice call.
- [Attachments of Any Size & Inline References (`attachments-and-inline-references.md`)](./attachments-and-inline-references.md) — `t3code@19145862` attachment limits (50 MiB per file, 2 GiB direct), storage, agent hand-off (`[Attached file … saved at: path]` + `<t3_context>`), caret-anchored inline chips and list continuation, mapped to zeronium's local `UploadImport`, streamed peer pushes, per-file type/size notes for the agent and "Image N" chips (`DIV-019`).
- [Reading Across Threads (`cross-thread-tools.md`)](./cross-thread-tools.md) — How T3 Code (`19145862`), Amp, the Claude Code SDK and Cursor's API let agents list, read, search, summarize and start threads (budgeted no-model digests, goal-directed reads, FTS search, environment-routed tools), mapped to `list_chats` digests, transcript search, time filters and cross-device project names (`DIV-020`).
- [Interactive User Questions & ACP Form Elicitation (`interactive-questions.md`)](./interactive-questions.md) — Comparison with `t3code@e036e0ae` on ACP `elicitation/create` (`mode: "form"`), Antigravity `ask_question` (`qN`/`qN_other`) & `interaction_*` questions, universal `ask_user` tool, and fast composer question UX.
- [Secret Requests (`secret-requests.md`)](./secret-requests.md) — How `t3code@e04631d4`'s `request_secret` keeps passwords and tokens out of the transcript (status-only card, separate answer RPC, one-use `secretRef` or owner-only file), and what `zeronium` adopted: files only, `temporary`/`forever` lifetime, the existing input card with a safe fallback for older apps, and a direct device RPC for the value.
- [Inline Charts & Visual Replies (`inline-visuals.md`)](./inline-visuals.md) — How `t3code@d690956b` shows charts in a reply (`html_preview` → `html_render`: a self-contained HTML page checked in headless Chromium, then shown in a sandboxed frame above the reply, plus a system-prompt rule to chart data with a trend or comparison), against zeronium's native Luau `show_visual`; why we kept native rendering and added chart `groups`/`marks`/`rules` and cut-off bars instead (`DIV-026`).
