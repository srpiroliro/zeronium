# Attachments of Any Size & Inline References in the Composer

- **Date researched:** 2026-12-16
- **Source:** [`pingdotgg/t3code`](https://github.com/pingdotgg/t3code) at `19145862` (`191458627967cefafaa31643ec6320f0b7bad522`), MIT
- **Question:** How does T3 Code limit, move, store and hand attachments to the agent, and how does its composer reference pasted screenshots and files inline? What should `zeronium` adopt?
- **Outcome in `zeronium`:** `DIV-019`, features.md §4 "Attachments of any size" and "Inline attachment references".

## T3 Code, as read in source

### Limits

All in `packages/contracts/src/chatAttachment.ts`:

| Limit | Value |
| --- | --- |
| Attachments per message | 100 |
| Each image, after compression | 10 MiB |
| All images in one message | 80 MiB |
| Each file | 50 MiB (the "50 MB limit") |
| Each file on a direct route (this machine or Tailscale) | 2 GiB |

- Images are compressed on the client to 10 MiB and at most 2000 px on the long side.
- When the agent shares the disk with the desktop, an oversized file is not refused. Its local path goes into the prompt as a link instead (`apps/web/src/components/chat/useComposerAttachmentIntake.ts:272-293`).
- The server reserves twice the file's size plus 1 GiB of free disk before a large upload (`apps/server/src/assets/AttachmentUpload.ts`).

### Transfer and storage

- Raw bytes go up by HTTP POST to a signed URL, with progress events. The upload starts as soon as the file is attached.
- Files are stored in `<stateDir>/attachments/`. Unsent files are swept after 24 hours, partial uploads after 1 hour, and deleting a thread deletes its files.

### What the agent receives

- Every attachment adds a line to the prompt: `[Attached file "x" is saved at: /abs/path]` (`packages/provider-core/src/server/attachmentPrompt.ts`).
- A `<t3_context>` block gives each file's name, MIME type and size.
- Images also go to the model as image blocks, and small PDFs as document blocks. Everything else is passed by path only.

### Composer

- The editor is Tiptap (ProseMirror).
- Inline chips are atom nodes inserted at the caret position captured at paste time. They are written into the prompt as `[name](t3-context://v1/file/<id>)`.
- Chips show the real file name, cut in the middle, with an image, file or video icon.
- Images also appear as a thumbnail strip, and file chips replace their strip rows.
- Enter (when it isn't the send key) continues `-`, `*`, `+`, `1.` and `1)` lists (`apps/web/src/composer-list-continuation.ts`).

## `zeronium` before this change

- **Size caps:** 24 MiB on the desktop (`apps/zgx/src/chat.rs`) and 32 MiB in the engine (`crates/engine/src/uploads.rs`).
- **Transfer:** the desktop read the whole file, base64-encoded it, and sent it in chunks over RPC. The engine then joined every chunk in memory before decoding.
- **Prompt trailer:** the agent already got each file's absolute path in the trailer, `Attached images (local files — open them to view):`. Small images (5 MiB or less for Claude) were also inlined.
- **Composer:** it already had inline chips (`[Image N](zeronium-image:N)`, `[name](zeronium-attachment:N)`) and Shift+Enter list continuation (`ds/markdown_edit.luau`). But a pasted screenshot became only a thumbnail tile named `Clipboard 3.04.05 PM.png`. The attach button made a tile with no chip, and a dropped file's chip went to the end of the text.

## What we adopted

1. **Never refuse a file for its size, and don't copy it through RPC when the engine shares the disk.** This is T3's same-disk idea, taken further. The new `UploadImport` RPC, local callers only, copies the file into `<profile>/uploads/`. `std::fs::copy` clones the file on APFS, Btrfs and XFS, so it uses no extra space there.
2. **For a chat on another device, stream from disk.** The file goes up in raw 768 KiB slices, each base64-encoded alone, with 6 in flight. The receiving engine decodes the chunks one by one into a part file and renames it at the end. Memory use is one chunk, and there is no size cap.
3. **Tell the agent each file's type and size beside its path,** like T3's `<t3_context>`. Large files and non-images are marked "not included in this message". This is added only at the agent boundary (`uploads::describe_attachments`). The stored trailer keeps its exact wording, so older clients and peers still parse it.
4. **Insert chips at the caret** for paste, the attach button and drop. Pasted screenshots are numbered "Image N", which is clearer than a clipboard time stamp when the list refers to them.
5. **Make the kinds look different.** Image chips use an accent tint, file chips a neutral one with a file-type icon. Image tiles and sent thumbnails carry the same number badge as their chip.

## What we left behind

- **Client-side image compression and per-message caps.** The user asked for no limit, and engine inlining already skips images over the inline cap.
- **Signed HTTP upload URLs.** The engine is on the same machine or reached over the peer link, so RPC chunks and the local import cover both cases.
- **Automatic deletion of unsent or old uploads.** The upload folder has never been swept. Deleting a multi-GB file the agent may still need is a product decision, so it is left for later.
- **Thumbnails inside chips.** zgx editor atoms draw only SVG icons, and `zgx` is a pinned upstream dependency. Image tiles, sent thumbnails and the lightbox show the picture instead.
