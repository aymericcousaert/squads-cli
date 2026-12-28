---
name: squads-cli
description: Expert guidance for using squads-cli to manage Microsoft Teams and Outlook operations. Use this skill when the user needs to interact with Teams chats, Outlook mail, or Calendar resources.
metadata:
  short-description: Manage Teams and Outlook via squads-cli
---

# squads-cli Agent Skill

Use this skill to efficiently manage Microsoft Teams and Outlook operations using the `squads-cli` tool.

## Core Capabilities

### 1. Global Search
Search across both Mail and Calendar simultaneously.
- **Command**: `squads-cli search "<query>"`
- **Options**: `--limit <N>`, `--format [json|table|plain]`

### 2. Teams Chats
- **List Chats**: `squads-cli chats list` (supports `--limit <N>`, `--search "<name>"`)
  - Search by member names or title: `squads-cli chats list --search "john"`
  - Group chats display member names (e.g., "John Doe & Alice Smith") instead of "Group (X members)"
- **List Chats with Members**: `squads-cli chats list --format json --with-members` (adds `people`: each other member's object ID and name, for avatars)
- **View Messages**: `squads-cli chats messages <chat-id>` (includes reactions column)
  - **System messages**: `--types` widens the `--format json` output: `text` (default, human messages), `thread_activity` (members added or removed, topic renames), `event` (calls), `all`. Comma separated. The table output stays human messages only.
- **Mark as Read**: `squads-cli chats read <chat-id>` (clears the chat's unread state in Teams; `--message-id <msg-id>` skips the newest-message lookup)
- **Send Message**: `squads-cli chats send <chat-id> "<content>"` or `squads-cli chats send --to <user> "<content>"`
  - **Direct to user**: Use `--to <name or email>` to send without knowing the chat ID:
    - `squads-cli chats send --to ada "Hello!"` (by first name)
    - `squads-cli chats send --to "Ada Fenwick" "Hello!"` (by full name)
    - `squads-cli chats send --to ada.fenwick@acme.example "Hello!"` (by email)
  - Automatically finds existing 1:1 chat or creates a new one
  - If multiple users match, shows them and asks for more specific name/email
  - Support for `--markdown` and `--stdin`.
  - **Image in the message**: `--image <path>` (png, jpg, gif; can be repeated). It shows in the message, the way a pasted screenshot does: `squads-cli chats send <chat-id> --image ./screen.png "Here it is"`
    - Images go under the text. To place them, use `--html` and write `<img src="cid:1">` where the first `--image` should be, `cid:2` for the second. `chats reply` does the same.
  - **File card**: `--attachment <path>` (can be repeated) uploads to your OneDrive and posts a link. Use it for documents; an image sent this way arrives as a file to open, not as a picture.
  - `--attachment` does not work in the Notes chat (`48:notes`): Graph cannot reach it. `--image` does.
- **Reply**: `squads-cli chats reply <chat-id> --message-id <msg-id> "<content>"`
  - `--image <path>` shows an image under the reply (png, jpg, gif; repeatable). The content can then be left out.
  - Support for `--markdown`.
- **Edit**: `squads-cli chats edit <chat-id> <msg-id> "<content>"` (only a message you sent)
  - Support for `--markdown`, `--html`, `--stdin` and `--file <path>`.
  - The content replaces the whole text. The reply quote, images and attached files stay.
  - An image between two pieces of text moves to one side, unless the new `--html` holds its `<img>` tag (from `chats messages --format json`) where it goes. `--remove-images` removes those the new content does not hold.
  - Write `@Name` again to keep someone the message already mentions. The command names the mentions it removed. A name the message did not mention before stays plain text.
- **React**: `squads-cli chats react <chat-id> --message-id <msg-id> <reaction>` (Supports all Teams emojis by name like `unicornhead`, `meltingface`, or characters like `🦄`, and your tenant's own emotes by their key). Use `--remove` to take one back.
- **View Reactions**: `squads-cli chats reactions <chat-id> --message-id <msg-id>` (see who reacted to a message)
- **Read Receipts**: `squads-cli chats receipts <chat-id>` (how far each member has read, as a message id). With `--format json` each row carries the raw `reaction` key, the `label` to draw, and an `object_id` on a custom emote only. No reactions prints `[]`.
- **View Mentions**: `squads-cli chats mentions` (find messages where you are @mentioned)
- **List Files**: `squads-cli chats files <chat-id>` (list files shared in a chat)
- **Download File**: `squads-cli chats download-file <chat-id> <file-id> --output ./file.pdf`
  - **Piping**: Use `-o -` to pipe content: `squads-cli chats download-file ... -o - | cat`
- **List Images**: `squads-cli chats images <chat-id>` (list images in chat messages)
- **Download Image**: `squads-cli chats download-image <url> --output ./image.png`

### 3. Outlook Mail
- **List/Search**: `squads-cli mail list` or `squads-cli mail search "<query>"`
- **Read**: `squads-cli mail read <msg-id>`
- **Send/Draft**: `squads-cli mail send --to <email> --subject <sub...> "<body>"`
  - Support for `--markdown` (convert Markdown to HTML) and `--html` (raw HTML).
  - Attach files with `--attachment <path>` (can be repeated): `squads-cli mail send --to user@co.com --subject "Report" "See attached" -a report.pdf -a data.xlsx`
  - Works on both `mail send` and `mail draft`.
- **Management**: `squads-cli mail mark <msg-id> --read`, `squads-cli mail delete <msg-id>`

### 4. Calendar & Availability
- **View Events**: `squads-cli calendar today` or `squads-cli calendar week`
- **Check Availability**: `squads-cli calendar free-busy --users "email1,email2" --date YYYY-MM-DD`
  - *Note*: Times are automatically localized to the system timezone.
- **Calendars**: `squads-cli calendar calendars` (lists all accessible calendars)

### 5. User Operations
- **Search Users**: `squads-cli users search "<name or email>"` (find users by name or email)
- **Profile Photo**: `squads-cli users photo <user-id|MRI|email> --output <file>` (`-o -` writes the bytes to stdout; `--group <group-id>` fetches a team's photo). **Exit 3 means nobody set a photo** — not a failure, so cache the answer rather than retrying.
- **Check Presence**: `squads-cli users presence` (your own presence)
- **Check User Presence**: `squads-cli users presence --user "<email>"` (specific user)
- **Check Multiple Users**: `squads-cli users presence --users "email1,email2"` (multiple users)
- **Set Your Own State**: `squads-cli users presence --set <available|busy|dnd|brb|away|reset>`. It sticks until something replaces it. `offline` is refused: the service reads it as a reset

### 6. Emoji and Custom Emotes
- **List Emoji**: `squads-cli emoji list` (every built-in Teams emoji: key, character, name, in Teams' own order; `--search <text>`, `--limit <n>`). Answers from a cache.
- **Emote Image**: `squads-cli emoji image <key|object-id> --output <file>` (`-o -` writes the bytes to stdout). **Exit 3 means the tenant has no such emote** — not a failure, so cache the answer rather than retrying.
- **Telling them apart**: a reaction `key` is a built-in emoji name (`like`) or a custom emote, which is `<name>;<object id>`. The semicolon is the only difference: a tenant may name its own emote `heart`, so never decide on the name. A skin tone arrives as `<key>-tone1` … `-tone5` and is still a built-in.
- **Withdrawn reactions**: taking a reaction back leaves its key on the message with an empty `users` list. Nobody reacted, so do not draw it.

### 7. Teams Channels
- **List Teams**: `squads-cli teams list`
- **List Channels**: `squads-cli teams channels <team-id>`
- **View Messages**: `squads-cli teams messages <team-id> <channel-id>` (includes reactions column)
- **Post to Channel**: `squads-cli teams post <team-id> <channel-id> "<message>"`
  - Support for `--subject`, `--markdown`, `--html` (raw HTML), and `--stdin`.
- **Reply in Channel**: `squads-cli teams reply <team-id> <channel-id> --message-id <id> "<reply>"`
  - Support for `--markdown`, `--html`, and `--stdin`.
- **Edit in Channel**: `squads-cli teams edit <team-id> <channel-id> --message-id <id> "<content>"`
  - Same options and rules as `chats edit`.
- **React in Channel**: `squads-cli teams react <team-id> <channel-id> --message-id <id> <reaction>`
  - Reactions: like, heart, laugh, surprised, sad, angry, skull, hourglass
  - Use `--remove` to remove a reaction
- **List Images**: `squads-cli teams images <team-id> <channel-id>` (list images in channel messages)
- **Download Image**: `squads-cli teams download-image <url> --output ./image.png`

### 8. Unified Feed
- **View All Activity**: `squads-cli feed` (combined view of chats and emails)
- **Filter by Mentions**: `squads-cli feed --mentions-only` (only items where you are @mentioned)
- **Filter Unread**: `squads-cli feed --unread`

### 9. Personal Notes
Shortcut to manage your personal "Notes" chat.
- **List Notes**: `squads-cli notes list`
- **Add Note**: `squads-cli notes add "<content>"` (Supports `--markdown` and `--stdin`)
- **Delete Note**: `squads-cli notes delete <msg-id>`

### 10. Real-time Watch
Stream Teams events as they happen, one JSON object per line.
- **Follow Messages**: `squads-cli watch --json`
- **Widen the Stream**: `squads-cli watch --json --events all` (or a comma list: `--events message,typing,read`)
- **One Chat Only**: `squads-cli watch --json --chat <chat-id>`
- **See Your Own Messages**: `squads-cli watch --json --include-self` (for a chat client: what you send from another device lands on the stream too)
- **Appear Online While Watching**: `squads-cli watch --json --report-activity` (the watch counts as one of your Teams clients, so colleagues see you available until it stops)

Every line carries `event`, `time` and `source`. Only `message` is sent unless you ask for more.

| `event` | Meaning | Fields on top of `event`, `time`, `source` |
|---|---|---|
| `message` | a new chat message | `chat_id`, `message_id`, `from`, `from_mri`, `content` |
| `message_update` | an edit, or a reaction landing on a message | same as `message` |
| `typing` | someone is typing | `chat_id`, `from` (usually empty) |
| `read` | someone moved their read marker | `chat_id` |
| `message_loss` | events were dropped, so resync | none |
| `presence` | a user's availability changed | `user_id`, `availability` |

`--chat` filters the chat events only. `message_loss` and `presence` always pass. Your own
messages and edits are dropped unless you pass `--include-self`. `message` is de-duplicated
by `message_id`, `message_update` is not, because an edit reuses the id.

## Best Practices for Agents

1. **Structured Output**: Always use `--format json` when you need to parse results programmatically (e.g., extracting `chat-id` or `msg-id`).
2. **Quick Message to Colleague**: Use `squads-cli chats send --to <name> "<message>"` to send a message directly by name or email - no need to find the chat ID first. This is the fastest way to message someone.
3. **Context Discovery**: When you need to browse conversations or find specific chats, use `squads-cli chats list`.
4. **Find Chats by Person**: Use `squads-cli chats list --search "name"` to find conversations with specific people. The search matches member names and chat titles (case-insensitive). Multiple words can be used and all must match (e.g., `--search "john alice"` finds "John Doe & Alice Smith").
5. **Availability Checks**: When scheduling, use `free-busy` first to find common slots.
6. **Markdown**: **ALWAYS** use `--markdown` when your message contains formatting characters like `**bold**`, `` `code` ``, or ` ``` ` code blocks. Without this flag, these characters are sent as literal text and won't render properly in Teams or Outlook emails.
7. **Check Presence Before Reaching Out**: Use `squads-cli users presence --user "<email>"` to check if someone is Available/Busy/Away before messaging.
8. **Find Users by Name**: Use `squads-cli users search "John"` to find user email/ID for messaging.
9. **Monitor Mentions**: Use `squads-cli chats mentions` or `squads-cli feed --mentions-only` to find messages that need your attention.
10. **Access Shared Content**: Use `squads-cli chats images` and `squads-cli chats files` to list and download content shared in chats.
11. **Monitor Reactions for Feedback**: Use `squads-cli chats messages` to see reactions summary, or `squads-cli chats reactions` for detailed info on who reacted. Reactions like thumbs up indicate approval/acknowledgment.
12. **Writing Style**: Refer to `WRITING_STYLE.md` in this directory to understand and mimic the user's communication style (tone, vocabulary, formatting) when sending messages or replies.
13. **Piping Files**: When needing to read file content (like .txt, .md, .csv, .json) from a chat, prefer using piping (`-o -`) to process it directly in memory rather than saving to a temporary file. Example: `squads-cli chats download-file ... -o - | cat`.

## Authentication

- **Login**: `squads-cli auth login`
  - Automatically opens browser for authentication
  - `-c, --copy-code`: Copy the auth code to clipboard automatically
  - `--no-browser`: Disable automatic browser opening
- **Check Status**: `squads-cli auth status`
- **Refresh Tokens**: `squads-cli auth refresh`
- **Logout**: `squads-cli auth logout`

## Installation / Setup
- **Install**: `squads-cli install` (copies to `~/.local/bin/`)
- **Update**: `squads-cli update` (downloads latest release from GitHub)
  - Automatically detects platform (Linux/macOS/Windows)
  - Downloads pre-built binary - no build tools required
- **Auto-update**: Checks for updates automatically once per day
  - Notifies if new version available
  - Disable with `SQUADS_CLI_NO_UPDATE=1` or in config: `update.auto_check = false`
