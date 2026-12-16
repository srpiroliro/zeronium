# Secret Requests: Asking for a Secret Without Sending It to the Model (`zeronium` vs. `t3code`)

- **Date researched:** 2026-12-16
- **Sources inspected:**
  - `t3code` (`https://github.com/pingdotgg/t3code`) @ `e04631d4`, License: MIT (`LICENSE`)
    - `t3code@e04631d4:packages/contracts/src/secretRequest.ts`
    - `t3code@e04631d4:packages/contracts/src/orchestratorMcp.ts` (`OrchestratorMcpRequestSecretInput` / `Result`)
    - `t3code@e04631d4:apps/server/src/secrets/SecretRequests.ts`
    - `t3code@e04631d4:apps/server/src/mcp/OrchestratorMcpService.ts` (`requestSecret`)
    - `t3code@e04631d4:apps/server/src/mcp/toolkits/orchestrator/tools.ts` (`request_secret`)
    - `t3code@e04631d4:packages/client-runtime/src/secretRequest.ts`, `apps/web/src/components/chat/SecretRequestCard.tsx`
- **Scope:** How an agent asks the person for a password, token or API key so that the value reaches the commands that need it but never the transcript or the model's context.

---

## How T3 Code does it

1. The agent calls the `request_secret` MCP tool (`label`, `reason`, optional `url`, up to 8 `fields`, `delivery: "secretRef" | "file"`, `timeoutMs`, `clientRequestId`). The tool is marked `anthropic/alwaysLoad`, because Claude Code deferred it behind ToolSearch and agents then asked in chat.
2. A `secret_request` turn item (a card) is recorded in the thread. It holds only status (`pending`, `saved`, `declined`, `cancelled`), never a value.
3. The client sends the value in a separate RPC (`SecretRequestAnswerInput`) to the server's secret store, keyed by an HMAC of thread + item id.
4. The agent gets either a one-use `secretRef` (consumed only by T3's own tools: MCP server config, webhook signatures; project-scoped; 24 h TTL), or, with `delivery: "file"`, an owner-only file path (dir 0700, file 0600, written with `wx`, swept after 24 h). It reads the file inside a command: `adb pair <ip:port> "$(cat <file>)"`.
5. Declined, cancelled and timed-out cards return fixed notes ("don't ask in chat").

Not a hard boundary: the agent can still `cat` the file, and output it prints reaches the model. The design keeps the value out of the chat by default.

## What `zeronium` adopted

| Aspect | `t3code@e04631d4` | `zeronium` |
| --- | --- | --- |
| Tool | `request_secret` MCP tool | `request_secret` in the built-in tool catalog (`crates/mcp/src/tools.rs`, CLI and MCP), offered only inside a chat and pinned to the calling chat (`CALLING_CHAT_METHODS`) |
| Delivery | `secretRef` or `file` | **Files only.** `file` for one value, `files` by field name for several |
| Lifetime | Fixed 24 h | `lifetime`: `temporary` (default, deleted 24 h after saving) or `forever` (kept in `<data dir>/secrets/kept/`, named after the card, until the person deletes it). No arbitrary durations |
| Card | New `secret_request` turn item | The existing input part (`MessagePart::Input`) with `UserInputQuestion.secret` set. The question's text and lone "Decline" option are a safe fallback for apps that predate the feature, so they never show a plain text box for the secret |
| Answer path | Separate RPC to the server | `AnswerSecretRequest` RPC straight to the chat's device: local IPC, forwarded by the local engine over the mTLS peer link (`targetDeviceId`, like `AddAgentApiKey`), or from the phone through the client relay (`host_rpc`). Never the chat doc's command queue |
| Answers through the chat | n/a | Any `RespondInput` for a secret card (an older app, a plugin, another agent) resolves it as declined, and only the label "Decline" is recorded. An orphaned answer never starts a new turn |
| Output masking | n/a | Saved values are registered with `zeronium_proto::redact`, so exact copies are masked in tool output kept in chats |

## What we left behind

- `secretRef` and the one-use store: zeronium has no tools that consume one yet. Could come back for MCP server keys.
- Pasting a value the person already typed in chat (`value`): the tool call's arguments are recorded in the transcript, so it would copy the secret once more.
- Per-request timeouts and `clientRequestId` retries: the card ends with the turn, like `ask_user`.
