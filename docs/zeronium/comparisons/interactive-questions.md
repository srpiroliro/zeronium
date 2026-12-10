# Interactive User Questions & ACP Form Elicitation (`zeronium` vs. `t3code`)

- **Date researched:** 2026-12-10
- **Sources inspected:**
  - `t3code` (`https://github.com/pingdotgg/t3code`) @ `e036e0ae` — License: MIT (`LICENSE`)
    - `t3code@e036e0ae:packages/provider-acp/src/server/adapter.ts`
    - `t3code@e036e0ae:packages/provider-acp/src/server/elicitationForm.ts`
    - `t3code@e036e0ae:apps/server/src/provider/acp/AntigravityProtocol.ts`
    - `t3code@e036e0ae:apps/server/src/provider/acp/AntigravityProtocol.test.ts`
    - `t3code@e036e0ae:apps/web/src/components/chat/ComposerPendingUserInputPanel.tsx`
- **Scope:** How interactive agent-to-user question forms work across ACP (especially Antigravity `ask_question` and Devin), native harnesses, universal MCP/CLI tools, and desktop/mobile composer UIs.

---

## Baseline in `zeronium` (Before This Change)

`zeronium` already had an end-to-end interactive question pipeline (`zeronium_proto::UserInputQuestion` / `UserInputAnswer`, `AgentEvent::InputRequested` / `InputResolved`, Loro `MessagePart::Input`, desktop `apps/zgx/ui/ds/composer_ask.luau` + `composer.luau`, and native iOS `apps/ios/Zeronium/Composer/QuestionPanel.swift`) wired for Claude Code (`AskUserQuestion`), Codex (`requestUserInput` + MCP form elicitation), OpenCode (`question.asked`), Muse (`request_user_input`), and Pi dialogs.

However, three gaps caused questions to fall back to plain text or drop custom answers:

1. **ACP harness (`crates/harness/src/acp/mod.rs`) lacked ACP form elicitation:** `run_initialize_params()` did not advertise `clientCapabilities.elicitation.form = {}` and `handle_server_request_live()` did not handle `elicitation/create` (`mode: "form"`). Without `elicitation.form`, Antigravity's `ask_question` falls back to printing numbered bullet lists (`[1] (Recommended) ...`) as plain markdown text.
2. **Antigravity legacy `interaction_*` requests misclassified as approvals:** `is_user_question()` only inspected option `kind`, missing `session/request_permission` calls whose `toolCallId` starts with `interaction_` (whose options all carry `kind: "allow_once"`).
3. **No universal `ask_user` tool & desktop UI gaps:** Harnesses without native question protocols (e.g., Cursor, Codex outside Plan Mode, or bare ACP agents) had no Zeronium built-in tool to trigger the composer question UI. Additionally, `apps/zgx/src/chat.rs` dropped typed custom text whenever an option was also selected, `optionDescriptions` / `prefill` weren't forwarded to `composer_ask`, and single-select picks required a separate Submit click.

---

## Side-by-Side Comparison

| Dimension | `t3code@e036e0ae` | `zeronium` (Implemented) |
| --- | --- | --- |
| ACP capability | Advertises `clientCapabilities.elicitation.form = {}` on all ACP adapters (`adapter.ts:3800`) | Advertises `clientCapabilities.elicitation.form = {}` in `run_initialize_params()` (`crates/harness/src/acp/mod.rs`) |
| Antigravity `ask_question` | `extractAntigravityElicitationForm` (`AntigravityProtocol.ts:202`) folds `qN_other` into single & multi-select `qN`, sorts `q1..q10` numerically, uses `field.title` as question text, routes custom text to `qN_other` | Implemented natively in `crates/harness/src/acp/elicitation.rs` (`form_for_harness`) with full unit + fake-ACP fixture tests |
| Generic ACP elicitation | `parseElicitationForm` (`elicitationForm.ts:251`) supports `string`/`enum`/`oneOf`, `array`/`anyOf`, `boolean`, `number`/`integer`, `<id>_other`/`<id>__other` folding, `cognition.ai/allowOther`, colliding label quoting | Implemented natively in `crates/harness/src/acp/elicitation.rs` |
| Antigravity `interaction_*` | `isAntigravityUserInputRequest` checks `toolCallId.startsWith("interaction_")` (`AntigravityProtocol.ts:89`) | `is_user_question(params, &options)` in `crates/harness/src/acp/mod.rs` checks `interaction_` prefix in addition to non-permission option kinds |
| Universal fallback tool | Provider-native only | Added built-in `ask_user` engine RPC (`methods::ASK_USER`) & MCP/CLI tool (`crates/mcp/src/tools.rs`) pinned to the calling chat via `AgentGuard` |
| Desktop composer UX | `ComposerPendingUserInputPanel.tsx`: single-select auto-advances after 200ms, typing custom text overrides/clears radio selection, renders option descriptions, keyboard shortcuts `1`-`9` | Fixed `apps/zgx/src/chat.rs` custom-text override/extension, added 180ms single-select auto-advance on click/digit, wired `optionDescriptions` (`detail`) & `prefill`, cleared radio state while typing custom text |

---

## What We Adopted vs. Left Behind

- **Adopted:** ACP `elicitation.form` capability & `elicitation/create` state machine, Antigravity `qN`/`qN_other` folding and numeric ordering, `interaction_*` classification, colliding-label disambiguation, Devin `cognition.ai/allowOther`, and fast single-select auto-advance + custom-text override UX.
- **Left behind:** TypeScript/Effect runtime abstractions (`effect-acp`, `OrchestrationV2`), web DOM focus listeners (replaced with ZGX Luau reactive state & `ui.after`), and T3-specific attachment-in-answer string formatting (Zeronium keeps clean `UserInputAnswer.labels` over Loro CRDT for desktop + native iOS).
