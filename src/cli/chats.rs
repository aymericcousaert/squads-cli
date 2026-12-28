use std::collections::HashMap;
use std::io::{self, Read};
use std::path::Path;

use anyhow::{anyhow, Context, Result};
use clap::{Args, Subcommand, ValueEnum};
use serde::Serialize;
use tabled::Tabled;

use crate::api::{
    check_image_numbers, read_upto, InlineImage, TeamsClient, BOT_MRI_PREFIX, DEFAULT_PAGE_SIZE,
};
use crate::config::Config;
use crate::names::{chat_title, resolve_member_names};
use crate::types::Chat;

use super::notes::NOTES_CHAT_ID;
use super::output::{print_error, print_output, print_single, print_success, print_warning};
use super::utils::{edited_html, html_escape, markdown_to_html, strip_html, truncate};
use super::OutputFormat;

#[derive(Args, Debug)]
pub struct ChatsCommand {
    #[command(subcommand)]
    pub command: ChatsSubcommand,
}

#[derive(Subcommand, Debug)]
pub enum ChatsSubcommand {
    /// List all chats
    List {
        /// Maximum number of chats to return
        #[arg(short, long, default_value = "50")]
        limit: usize,

        /// Search/filter chats by member names or title (case-insensitive, all words must match)
        #[arg(short, long)]
        search: Option<String>,

        /// Add each chat's other members to the --format json output
        #[arg(long)]
        with_members: bool,
    },

    /// Show chat details
    Show {
        /// Chat ID
        chat_id: String,
    },

    /// Get messages from a chat
    Messages {
        /// Chat ID
        chat_id: String,

        /// Maximum number of messages to retrieve. Also sizes the fetch, so a
        /// small limit is a smaller and faster response. [default: 50]
        #[arg(short, long)]
        limit: Option<usize>,

        /// Message kinds to put in the --format json output, comma separated.
        /// Human messages only by default.
        #[arg(long, value_enum, value_delimiter = ',', default_value = "text")]
        types: Vec<MessageKind>,
    },

    /// Mark a chat as read
    Read {
        /// Chat ID
        chat_id: String,

        /// Message to read up to. The newest one is looked up when not given.
        #[arg(short, long)]
        message_id: Option<String>,
    },

    /// Show how far each member has read
    Receipts {
        /// Chat ID
        chat_id: String,
    },

    /// Send a message to a chat
    Send {
        /// Chat ID (or message if --to is used)
        chat_id_or_message: Option<String>,

        /// Message content (when chat_id is provided)
        message: Option<String>,

        /// Send to a user by name or email (finds or creates 1:1 chat)
        #[arg(short, long)]
        to: Option<String>,

        /// Read message from stdin
        #[arg(short, long)]
        stdin: bool,

        /// Read message from file
        #[arg(long)]
        file: Option<String>,

        /// Treat message as Markdown and convert to HTML
        #[arg(short, long)]
        markdown: bool,

        /// Send raw HTML without escaping
        #[arg(long)]
        html: bool,

        /// Attach file(s) (can be specified multiple times)
        #[arg(short, long = "attachment")]
        attachments: Vec<String>,

        /// Show image(s) in the message itself, the way a pasted screenshot
        /// shows, instead of as a file card (png, jpg, gif; can be repeated)
        ///
        /// They go under the message. With --html, write <img src="cid:1">
        /// where the first one should be, cid:2 for the second, and so on
        #[arg(short, long = "image")]
        images: Vec<String>,
    },

    /// Create a new chat
    Create {
        /// User IDs or email addresses to add to the chat, comma-separated
        #[arg(short, long)]
        members: String,

        /// Chat topic (for group chats)
        #[arg(short, long)]
        topic: Option<String>,
    },

    /// Reply to a specific message in a thread
    Reply {
        /// Chat ID
        chat_id: String,

        /// Message ID to reply to
        #[arg(short, long)]
        message_id: String,

        /// Reply content (may be left out with --image)
        #[arg(required_unless_present = "images")]
        content: Option<String>,

        /// Treat content as Markdown and convert to HTML
        #[arg(long)]
        markdown: bool,

        /// Send raw HTML without escaping
        #[arg(long)]
        html: bool,

        /// Show image(s) under the reply, the way a pasted screenshot shows
        /// (png, jpg, gif; can be repeated)
        ///
        /// With --html, <img src="cid:1"> says where the first one goes
        #[arg(short, long = "image")]
        images: Vec<String>,
    },

    /// Edit a message you sent
    Edit {
        /// Chat ID
        chat_id: String,

        /// Message ID to edit
        message_id: String,

        /// New message content
        #[arg(
            required_unless_present_any = ["stdin", "file"],
            conflicts_with_all = ["stdin", "file"]
        )]
        content: Option<String>,

        /// Read message from stdin
        #[arg(short, long, conflicts_with = "file")]
        stdin: bool,

        /// Read message from file
        #[arg(long)]
        file: Option<String>,

        /// Treat message as Markdown and convert to HTML
        #[arg(short, long, conflicts_with = "html")]
        markdown: bool,

        /// Send raw HTML without escaping
        #[arg(long)]
        html: bool,

        /// Remove the images the new content does not hold
        ///
        /// Without it they stay. Put an <img> of the message in --html to
        /// keep that one, where you want it
        #[arg(long, requires = "html")]
        remove_images: bool,
    },

    /// Delete a message
    Delete {
        /// Chat ID
        chat_id: String,

        /// Message ID to delete
        message_id: String,
    },

    /// React to a message
    React {
        /// Chat ID
        chat_id: String,

        /// Message ID to react to
        #[arg(short, long)]
        message_id: String,

        /// Reaction: an emoji key or character (like, heart, 👍), or a custom
        /// emote's key as it arrives on a message, `<name>;<object id>`
        reaction: String,

        /// Remove the reaction instead of adding it
        #[arg(long)]
        remove: bool,
    },

    /// Find messages where you are @mentioned
    Mentions {
        /// Maximum number of messages to scan per chat
        #[arg(short, long, default_value = "50")]
        limit: usize,
    },

    /// List files shared in a chat
    Files {
        /// Chat ID
        chat_id: String,

        /// Maximum number of messages to scan for files
        #[arg(short, long, default_value = "50")]
        limit: usize,
    },

    /// Download a file from a chat
    DownloadFile {
        /// Chat ID
        chat_id: String,

        /// File URL or ID
        file_id: String,

        /// Output file path
        #[arg(short, long)]
        output: Option<String>,
    },

    /// List images shared in a chat
    Images {
        /// Chat ID
        chat_id: String,

        /// Specific message ID to get images from (optional)
        #[arg(short, long)]
        message_id: Option<String>,

        /// Maximum number of messages to scan for images
        #[arg(short, long, default_value = "50")]
        limit: usize,
    },

    /// Download an image from a chat
    DownloadImage {
        /// Image URL (from images list)
        image_url: String,

        /// Output file path
        #[arg(short, long)]
        output: Option<String>,
    },

    /// View reactions on a specific message
    Reactions {
        /// Chat ID
        chat_id: String,

        /// Message ID to get reactions for
        #[arg(short, long)]
        message_id: String,
    },
}

#[derive(Debug, Serialize, Tabled)]
struct ChatRow {
    #[tabled(rename = "ID")]
    id: String,
    #[tabled(rename = "Title")]
    title: String,
    #[tabled(rename = "Members")]
    members: usize,
    #[tabled(rename = "Unread")]
    unread: String,
    #[tabled(rename = "Type")]
    chat_type: String,
    /// Off unless --with-members asked for it, so the output existing scripts
    /// read is unchanged.
    #[tabled(skip)]
    #[serde(skip_serializing_if = "Option::is_none")]
    people: Option<Vec<ChatPerson>>,
}

/// Someone in a chat other than you, in the order the chat lists them. Enough
/// to draw an avatar: the ID fetches the photo, the name is the fallback.
#[derive(Debug, Serialize)]
struct ChatPerson {
    id: String,
    name: String,
}

#[derive(Debug, Serialize, Tabled)]
struct MessageRow {
    #[tabled(rename = "ID")]
    id: String,
    #[tabled(rename = "From")]
    from: String,
    #[tabled(rename = "Status")]
    status: String,
    #[tabled(rename = "Time")]
    time: String,
    #[tabled(rename = "Reactions")]
    reactions: String,
    #[tabled(rename = "Content")]
    content: String,
}

#[derive(Debug, Serialize, Tabled)]
struct MentionRow {
    #[tabled(rename = "Chat")]
    chat: String,
    #[tabled(rename = "From")]
    from: String,
    #[tabled(rename = "Time")]
    time: String,
    #[tabled(rename = "Content")]
    content: String,
    #[tabled(rename = "Message ID")]
    message_id: String,
}

#[derive(Debug, Serialize, Tabled)]
struct FileRow {
    #[tabled(rename = "Name")]
    name: String,
    #[tabled(rename = "Type")]
    file_type: String,
    #[tabled(rename = "URL")]
    url: String,
    #[tabled(rename = "Message ID")]
    message_id: String,
}

#[derive(Debug, Serialize, Tabled)]
struct ImageRow {
    #[tabled(rename = "URL")]
    url: String,
    #[tabled(rename = "From")]
    from: String,
    #[tabled(rename = "Time")]
    time: String,
    #[tabled(rename = "Message ID")]
    message_id: String,
}

#[derive(Debug, Clone, Serialize)]
struct MentionJson {
    chat_id: String,
    chat_name: String,
    message_id: String,
    from: String,
    time: String,
    content: String,
}

#[derive(Debug, Clone, Serialize)]
struct FileJson {
    chat_id: String,
    message_id: String,
    file_name: String,
    file_type: String,
    file_url: String,
    share_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
struct ImageJson {
    chat_id: String,
    message_id: String,
    image_url: String,
    from: String,
    time: String,
}

#[derive(Debug, Serialize, Tabled)]
struct ReactionRow {
    #[tabled(rename = "Reaction")]
    reaction: String,
    #[tabled(rename = "User")]
    user: String,
    #[tabled(rename = "Time")]
    time: String,
}

#[derive(Debug, Clone, Serialize)]
struct ReactionJson {
    /// The raw key, as Teams stores it. `<name>;<object id>` for a custom emote.
    reaction: String,
    /// What to draw: the character for a built-in, the tenant's name for a
    /// custom emote.
    label: String,
    /// Set only for a custom emote, and what `emoji image` takes.
    #[serde(skip_serializing_if = "Option::is_none")]
    object_id: Option<String>,
    user_mri: String,
    user_name: Option<String>,
    timestamp: u64,
}

pub async fn execute(cmd: ChatsCommand, config: &Config, format: OutputFormat) -> Result<()> {
    match cmd.command {
        ChatsSubcommand::List {
            limit,
            search,
            with_members,
        } => list(config, limit, search, with_members, format).await,
        ChatsSubcommand::Show { chat_id } => show(config, &chat_id, format).await,
        ChatsSubcommand::Messages {
            chat_id,
            limit,
            types,
        } => messages(config, &chat_id, limit, &types, format).await,
        ChatsSubcommand::Read {
            chat_id,
            message_id,
        } => read(config, &chat_id, message_id, format).await,
        ChatsSubcommand::Receipts { chat_id } => receipts(config, &chat_id, format).await,
        ChatsSubcommand::Send {
            chat_id_or_message,
            message,
            to,
            stdin,
            file,
            markdown,
            html,
            attachments,
            images,
        } => {
            send(
                config,
                chat_id_or_message,
                to,
                Body {
                    message,
                    stdin,
                    file,
                    markdown,
                    html,
                    attachments,
                    images,
                },
            )
            .await
        }
        ChatsSubcommand::Create { members, topic } => create(config, &members, topic, format).await,
        ChatsSubcommand::Reply {
            chat_id,
            message_id,
            content,
            markdown,
            html,
            images,
        } => {
            let content = content.unwrap_or_default();
            let images = read_images(&images)?;
            reply(
                config,
                &chat_id,
                &message_id,
                &content,
                markdown,
                html,
                &images,
            )
            .await
        }
        ChatsSubcommand::Edit {
            chat_id,
            message_id,
            content,
            stdin,
            file,
            markdown,
            html,
            remove_images,
        } => {
            let html = edited_html(content, stdin, file, markdown, html)?;
            edit(config, &chat_id, &message_id, &html, remove_images).await
        }
        ChatsSubcommand::Delete {
            chat_id,
            message_id,
        } => delete(config, &chat_id, &message_id).await,
        ChatsSubcommand::React {
            chat_id,
            message_id,
            reaction,
            remove,
        } => react(config, &chat_id, &message_id, &reaction, remove).await,
        ChatsSubcommand::Mentions { limit } => mentions(config, limit, format).await,
        ChatsSubcommand::Files { chat_id, limit } => files(config, &chat_id, limit, format).await,
        ChatsSubcommand::DownloadFile {
            chat_id,
            file_id,
            output,
        } => download_file(config, &chat_id, &file_id, output).await,
        ChatsSubcommand::Images {
            chat_id,
            message_id,
            limit,
        } => images(config, &chat_id, message_id, limit, format).await,
        ChatsSubcommand::DownloadImage { image_url, output } => {
            download_image(config, &image_url, output).await
        }
        ChatsSubcommand::Reactions {
            chat_id,
            message_id,
        } => reactions(config, &chat_id, &message_id, format).await,
    }
}

async fn list(
    config: &Config,
    limit: usize,
    search: Option<String>,
    with_members: bool,
    format: OutputFormat,
) -> Result<()> {
    let client = TeamsClient::new(config)?;
    let details = client.get_user_details().await?;

    // Get current user's ID to exclude from member names
    let my_user_id = client.get_me().await.ok().map(|me| me.id);

    // Without a search filter only the first `limit` chats can reach the output,
    // so resolving names for the rest is wasted work. An account can have
    // hundreds of chats.
    let candidates: Vec<&Chat> = if search.is_some() {
        details.chats.iter().collect()
    } else {
        details.chats.iter().take(limit).collect()
    };
    let user_names = resolve_member_names(&client, &candidates, my_user_id.as_deref()).await;

    // Build chat rows with resolved names
    // Split search into words for fuzzy matching (all words must match)
    let search_words: Option<Vec<String>> = search.as_ref().map(|s| {
        s.to_lowercase()
            .split_whitespace()
            .map(String::from)
            .collect()
    });

    let rows: Vec<ChatRow> = details
        .chats
        .into_iter()
        .filter_map(|chat| {
            let title = get_chat_display_name(&chat, &user_names, my_user_id.as_ref());

            // Apply search filter if provided (all words must match)
            if let Some(ref words) = search_words {
                let title_lower = title.to_lowercase();
                if !words.iter().all(|word| title_lower.contains(word)) {
                    return None;
                }
            }

            let people =
                with_members.then(|| other_members(&chat, &user_names, my_user_id.as_ref()));

            Some(ChatRow {
                id: chat.id,
                title: truncate(&title, 40),
                members: chat.members.len(),
                unread: if chat.is_read == Some(false) {
                    "Yes".to_string()
                } else {
                    "No".to_string()
                },
                chat_type: chat.chat_type.unwrap_or_else(|| "chat".to_string()),
                people,
            })
        })
        .take(limit)
        .collect();

    print_output(&rows, format);
    Ok(())
}

/// The chat's members other than you, named as well as they can be. Bots are
/// left out: they have no Graph identity and no photo to fetch.
fn other_members(
    chat: &Chat,
    user_names: &HashMap<String, String>,
    my_user_id: Option<&String>,
) -> Vec<ChatPerson> {
    chat.members
        .iter()
        .filter(|member| !member.mri.starts_with(BOT_MRI_PREFIX))
        .filter_map(|member| {
            let id = member.object_id.as_ref()?;
            if my_user_id == Some(id) {
                return None;
            }
            let name = user_names
                .get(id)
                .cloned()
                .or_else(|| member.display_name.clone())
                .unwrap_or_default();
            Some(ChatPerson {
                id: id.clone(),
                name,
            })
        })
        .collect()
}

/// Get display name for a chat based on members (similar to TUI logic)
fn get_chat_display_name(
    chat: &Chat,
    user_names: &HashMap<String, String>,
    my_user_id: Option<&String>,
) -> String {
    if let Some(title) = chat_title(chat) {
        return title.to_string();
    }

    // Get member names, excluding myself
    let member_names: Vec<String> = chat
        .members
        .iter()
        .filter_map(|m| {
            let obj_id = m.object_id.as_ref()?;
            // Skip if this is me
            if my_user_id == Some(obj_id) {
                return None;
            }
            // Look up name in cache, then try displayName from API response
            user_names
                .get(obj_id)
                .cloned()
                .or_else(|| m.display_name.clone())
        })
        .collect();

    if !member_names.is_empty() {
        // Join names with "&"
        if member_names.len() <= 3 {
            return member_names.join(" & ");
        } else {
            // For many members, show first 2 and count
            return format!(
                "{} & {} +{}",
                member_names[0],
                member_names[1],
                member_names.len() - 2
            );
        }
    }

    // Fallback: try to get name from last message sender (if not from me)
    if let Some(last_msg) = &chat.last_message {
        if chat.is_last_message_from_me != Some(true) {
            if let Some(name) = &last_msg.im_display_name {
                return name.clone();
            }
        }
    }

    // Final fallback
    if chat.is_one_on_one == Some(true) {
        "1:1 Chat".to_string()
    } else {
        format!("Group ({} members)", chat.members.len())
    }
}

async fn show(config: &Config, chat_id: &str, format: OutputFormat) -> Result<()> {
    let client = TeamsClient::new(config)?;
    let details = client.get_user_details().await?;

    if let Some(chat) = details.chats.into_iter().find(|c| c.id == chat_id) {
        print_single(&chat, format);
    } else {
        print_error(&format!("Chat not found: {}", chat_id));
    }

    Ok(())
}

/// A kind of message, grouped by the `messagetype` chatsvc sends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum MessageKind {
    /// A message someone typed: `RichText/Html` or `Text`
    #[value(name = "text")]
    Text,
    /// Members added or removed, topic renames: `ThreadActivity/*`
    #[value(name = "thread_activity", alias = "thread-activity")]
    ThreadActivity,
    /// Call records and other events: `Event/*`
    #[value(name = "event")]
    Event,
    /// Every message the chat returned, whatever its type
    #[value(name = "all")]
    All,
}

/// The kind of a wire `messagetype`. `None` for a type we do not group, which
/// only `all` selects.
fn message_kind(message_type: Option<&str>) -> Option<MessageKind> {
    match message_type? {
        "RichText/Html" | "Text" => Some(MessageKind::Text),
        t if t.starts_with("ThreadActivity/") => Some(MessageKind::ThreadActivity),
        t if t.starts_with("Event/") => Some(MessageKind::Event),
        _ => None,
    }
}

/// True when the output was asked for this message.
fn wants_message(selected: &[MessageKind], message_type: Option<&str>) -> bool {
    selected.contains(&MessageKind::All)
        || message_kind(message_type).is_some_and(|kind| selected.contains(&kind))
}

/// What `--limit` means when it is not given.
const DEFAULT_MESSAGE_LIMIT: usize = 50;

/// The page to ask for so `limit` human messages survive the filtering below.
/// Call records and joins are dropped after the fetch, so ask for a few spare.
fn page_for(limit: usize) -> usize {
    limit.saturating_add(20).min(DEFAULT_PAGE_SIZE)
}

async fn messages(
    config: &Config,
    chat_id: &str,
    limit: Option<usize>,
    types: &[MessageKind],
    format: OutputFormat,
) -> Result<()> {
    let client = TeamsClient::new(config)?;
    // No --limit keeps the whole page, so what this printed before it could ask
    // for less, it still prints.
    let conversations = match limit {
        Some(limit) => {
            client
                .get_conversations_page(chat_id, None, page_for(limit))
                .await?
        }
        None => client.get_conversations(chat_id, None).await?,
    };
    let limit = limit.unwrap_or(DEFAULT_MESSAGE_LIMIT);

    let json = matches!(format, OutputFormat::Json);
    if !json && types != [MessageKind::Text] {
        eprintln!("note: --types shapes the --format json output only");
    }

    // A terminal listing wants people talking, not call records, so only the
    // json output follows --types.
    let selected: &[MessageKind] = if json { types } else { &[MessageKind::Text] };

    let filtered_messages: Vec<_> = conversations
        .messages
        .into_iter()
        .filter(|m| wants_message(selected, m.message_type.as_deref()))
        .take(limit)
        .collect();

    match format {
        OutputFormat::Json => {
            // Return full message data for AI agents
            print_single(&filtered_messages, format);
        }
        _ => {
            let rows: Vec<MessageRow> = filtered_messages
                .into_iter()
                .map(|msg| {
                    let content = msg.content.map(|c| strip_html(&c)).unwrap_or_default();
                    let reactions = crate::api::emoji::format_reactions_summary(&msg.properties);

                    let mut status = Vec::new();
                    if let Some(props) = &msg.properties {
                        if props.deletetime > 0 {
                            status.push("DELETED");
                        }
                        if props.systemdelete {
                            status.push("SYS_DEL");
                        }
                    }
                    let status_str = if status.is_empty() {
                        "ACTIVE".to_string()
                    } else {
                        status.join("|")
                    };

                    MessageRow {
                        id: msg.id.unwrap_or_default(),
                        from: msg
                            .im_display_name
                            .unwrap_or_else(|| msg.from.unwrap_or_else(|| "Unknown".to_string())),
                        status: status_str,
                        time: msg.original_arrival_time.unwrap_or_default(),
                        reactions,
                        content: truncate(&content, 50),
                    }
                })
                .collect();

            print_output(&rows, format);
        }
    }
    Ok(())
}

#[allow(clippy::too_many_arguments)]
/// What `chats read` prints, so a caller can see which message the read
/// watermark was moved to.
#[derive(Debug, Serialize)]
struct ReadJson {
    chat_id: String,
    message_id: Option<String>,
}

/// One member's read marker, as the json stream and the table both show it.
#[derive(Debug, Serialize, Tabled)]
struct ReceiptRow {
    #[tabled(rename = "Member")]
    mri: String,
    /// The newest message they have read, as a message id. "0" when Teams has
    /// no marker for them, which is a member who has never opened the chat.
    #[tabled(rename = "Read up to")]
    read_upto: String,
}

/// How far each member has read. One request, and the only way to know whether
/// a message you sent has been seen: the push socket reports a marker only when
/// somebody moves it.
async fn receipts(config: &Config, chat_id: &str, format: OutputFormat) -> Result<()> {
    let client = TeamsClient::new(config)?;
    let horizons = client.get_consumption_horizons(chat_id).await?;

    let rows: Vec<ReceiptRow> = horizons
        .consumptionhorizons
        .into_iter()
        .map(|h| ReceiptRow {
            mri: h.id,
            read_upto: read_upto(&h.consumptionhorizon).to_string(),
        })
        .collect();

    print_output(&rows, format);
    Ok(())
}

async fn read(
    config: &Config,
    chat_id: &str,
    message_id: Option<String>,
    format: OutputFormat,
) -> Result<()> {
    let client = TeamsClient::new(config)?;
    // The watermark names the newest message you have seen, so one has to be
    // looked up when the caller names none. A one-message page covers it.
    let message_id = match message_id {
        Some(id) => Some(id),
        None => newest_message_id(&client, chat_id).await?,
    };

    client
        .mark_chat_read(chat_id, message_id.as_deref())
        .await?;

    match format {
        OutputFormat::Json => print_single(
            &ReadJson {
                chat_id: chat_id.to_string(),
                message_id,
            },
            format,
        ),
        _ => print_success("Chat marked read"),
    }
    Ok(())
}

/// The newest message in a chat, or None when it holds nothing. The service
/// hands messages back newest first, so the first of them is the one wanted.
async fn newest_message_id(client: &TeamsClient, chat_id: &str) -> Result<Option<String>> {
    let convs = client.get_conversations_page(chat_id, None, 1).await?;
    Ok(convs.messages.into_iter().find_map(|m| m.id))
}

/// Where the message body comes from and how to read it. Grouped because they
/// travel together from the command line to the sent message.
struct Body {
    message: Option<String>,
    stdin: bool,
    file: Option<String>,
    markdown: bool,
    html: bool,
    attachments: Vec<String>,
    images: Vec<String>,
}

async fn send(
    config: &Config,
    chat_id_or_message: Option<String>,
    to: Option<String>,
    body: Body,
) -> Result<()> {
    let Body {
        message,
        stdin,
        file,
        markdown,
        html,
        attachments,
        images,
    } = body;
    // When --to is used, the first positional arg is the message, not chat_id
    let (chat_id, actual_message) = if to.is_some() {
        (None, chat_id_or_message)
    } else {
        (chat_id_or_message, message)
    };

    let content = if let Some(msg) = actual_message {
        msg
    } else if stdin {
        let mut buffer = String::new();
        io::stdin().read_to_string(&mut buffer)?;
        buffer.trim().to_string()
    } else if let Some(path) = file {
        std::fs::read_to_string(&path)?
    } else if !attachments.is_empty() || !images.is_empty() {
        // A file or an image on its own is a message.
        String::new()
    } else {
        print_error("No message provided. Use --stdin or --file, or provide message as argument.");
        return Ok(());
    };

    if content.is_empty() && attachments.is_empty() && images.is_empty() {
        print_error("Message cannot be empty");
        return Ok(());
    }

    let client = TeamsClient::new(config)?;

    // Resolve the chat ID
    let destination = if let Some(to_query) = to {
        // Search for user by name or email
        resolve_user_to_chat(&client, &to_query).await?
    } else if let Some(id) = chat_id {
        Destination {
            label: format!("chat {}", id),
            chat_id: id,
        }
    } else {
        print_error("Either chat_id or --to must be provided");
        return Ok(());
    };

    let html_body = if content.is_empty() {
        String::new()
    } else if html {
        content
    } else if markdown {
        markdown_to_html(&content)
    } else {
        format!("<p>{}</p>", html_escape(&content))
    };
    check_image_numbers(&html_body, images.len())?;

    if attachments.is_empty() && images.is_empty() {
        client
            .send_message(&destination.chat_id, &html_body, None)
            .await?;
        print_success(&format!("Message sent to {}", destination.label));
        return Ok(());
    }

    // The Notes chat only exists on the internal chat service, so Graph cannot
    // post to it. Stop before uploading anything.
    if destination.chat_id == NOTES_CHAT_ID {
        if !attachments.is_empty() {
            return Err(anyhow!("Attachments are not supported in your Notes chat"));
        }
        let inline = read_images(&images)?;
        client
            .send_message_with_images(&destination.chat_id, &html_body, &inline)
            .await?;
        print_success(&format!("Message sent to {}", destination.label));
        return Ok(());
    }

    // Check every path before the first upload: bailing halfway would leave the
    // earlier files sitting in OneDrive with nothing pointing at them.
    let paths: Vec<&Path> = attachments.iter().map(Path::new).collect();
    if let Some(missing) = paths.iter().find(|p| !p.is_file()) {
        return Err(anyhow!("Attachment not found: {}", missing.display()));
    }
    let inline = read_images(&images)?;

    let mut files = Vec::with_capacity(paths.len());
    for path in paths {
        files.push(client.upload_chat_file(path).await?);
    }

    client
        .send_message_with_files(&destination.chat_id, &html_body, &files, &inline)
        .await?;
    let names: Vec<&str> = files
        .iter()
        .map(|f| f.name.as_str())
        .chain(images.iter().map(String::as_str))
        .collect();
    print_success(&format!(
        "Message sent to {} with {}",
        destination.label,
        names.join(", ")
    ));

    Ok(())
}

/// A chat that was positively identified as the target of a send
struct Destination {
    chat_id: String,
    /// Who the message goes to, for the success line
    label: String,
}

/// Resolve a user query (name or email) to the chat to send to.
///
/// Never falls back to an arbitrary chat: if the query does not identify one
/// person, this returns an error instead of picking a chat.
async fn resolve_user_to_chat(client: &TeamsClient, query: &str) -> Result<Destination> {
    // Search for users matching the query
    let users_response = client.search_users(query, 10).await?;
    let users = &users_response.value;

    if users.is_empty() {
        anyhow::bail!("No users found matching \"{}\"", query);
    }

    // Case-insensitive and accent-safe: to_lowercase() folds non-ASCII letters,
    // eq_ignore_ascii_case() does not
    let wanted = query.to_lowercase();
    let user = if users.len() == 1 {
        &users[0]
    } else if let Some(user) = users.iter().find(|u| {
        u.mail
            .as_ref()
            .is_some_and(|e: &String| e.to_lowercase() == wanted)
    }) {
        user
    } else if let Some(user) = users.iter().find(|u| {
        u.display_name
            .as_ref()
            .is_some_and(|n: &String| n.to_lowercase() == wanted)
    }) {
        user
    } else {
        // Multiple matches, show them to the user
        eprintln!("Multiple users found matching \"{}\":", query);
        for (i, user) in users.iter().enumerate() {
            let name = user.display_name.as_deref().unwrap_or("Unknown");
            let email = user.mail.as_deref().unwrap_or("no email");
            eprintln!("  {}. {} ({})", i + 1, name, email);
        }
        anyhow::bail!("Please use full name or email to be more specific");
    };

    let name = user
        .display_name
        .clone()
        .or_else(|| user.mail.clone())
        .unwrap_or_else(|| user.id.clone());

    let me = client.get_me().await?;

    // A chat with yourself is the Notes chat, not a 1:1 chat
    if me.id.eq_ignore_ascii_case(&user.id) {
        return Ok(Destination {
            chat_id: NOTES_CHAT_ID.to_string(),
            label: format!("your Notes ({})", name),
        });
    }

    let chat_id = find_one_on_one_chat(client, &user.id, &me.id).await?;
    Ok(Destination {
        chat_id,
        label: name,
    })
}

/// Whether this chat is the 1:1 chat between you and `user_id`.
///
/// Apps added to the chat are `28:` members and do not count. The single other
/// person must be that user: "the user is a member" alone would match every
/// 1:1 chat when the target is yourself.
fn is_one_on_one_with(chat: &Chat, user_id: &str, my_user_id: &str) -> bool {
    let people: Vec<_> = chat
        .members
        .iter()
        .filter(|m| !m.mri.starts_with(BOT_MRI_PREFIX))
        .collect();
    if people.len() != 2 {
        return false;
    }
    let others: Vec<&str> = people
        .iter()
        .filter_map(|m| m.object_id.as_deref())
        .filter(|id| !id.eq_ignore_ascii_case(my_user_id))
        .collect();

    others.len() == 1 && others[0].eq_ignore_ascii_case(user_id)
}

/// Find the existing 1:1 chat with a user, or create one.
async fn find_one_on_one_chat(
    client: &TeamsClient,
    user_id: &str,
    my_user_id: &str,
) -> Result<String> {
    let details = client.get_user_details().await?;

    if let Some(chat) = details
        .chats
        .iter()
        .find(|chat| is_one_on_one_with(chat, user_id, my_user_id))
    {
        return Ok(chat.id.clone());
    }

    // No existing chat found, create a new one
    let new_chat = client.create_chat(vec![user_id], None).await?;
    Ok(new_chat.id)
}

async fn create(
    config: &Config,
    members: &str,
    topic: Option<String>,
    format: OutputFormat,
) -> Result<()> {
    let client = TeamsClient::new(config)?;
    let member_list: Vec<&str> = members.split(',').map(|s| s.trim()).collect();

    let chat = client.create_chat(member_list, topic.as_deref()).await?;

    match format {
        OutputFormat::Json => {
            print_single(&chat, format);
        }
        _ => {
            print_success(&format!("Chat created with ID: {}", chat.id));
            if let Some(t) = chat.topic {
                println!("Topic: {}", t);
            }
            if let Some(url) = chat.web_url {
                println!("Open in Teams: {}", url);
            }
        }
    }
    Ok(())
}

/// Read the images a message will show. All of them before the first upload,
/// and an error rather than a message sent without one.
fn read_images(paths: &[String]) -> Result<Vec<InlineImage>> {
    paths
        .iter()
        .map(|path| {
            let path = Path::new(path);
            let content_type = InlineImage::content_type_of(path)
                .ok_or_else(|| anyhow!("Not a png, jpg or gif image: {}", path.display()))?;
            let bytes = std::fs::read(path)
                .with_context(|| format!("Cannot read image {}", path.display()))?;
            Ok(InlineImage {
                content_type,
                bytes,
            })
        })
        .collect()
}

async fn reply(
    config: &Config,
    chat_id: &str,
    message_id: &str,
    content: &str,
    markdown: bool,
    html: bool,
    images: &[InlineImage],
) -> Result<()> {
    let client = TeamsClient::new(config)?;

    let html_body = if content.is_empty() {
        String::new()
    } else if html {
        content.to_string()
    } else if markdown {
        markdown_to_html(content)
    } else {
        format!("<p>{}</p>", html_escape(content))
    };

    check_image_numbers(&html_body, images.len())?;
    client
        .reply_to_message(chat_id, message_id, &html_body, images)
        .await?;
    print_success("Reply sent");
    Ok(())
}

pub(super) async fn edit(
    config: &Config,
    conversation_id: &str,
    message_id: &str,
    html: &str,
    remove_images: bool,
) -> Result<()> {
    let client = TeamsClient::new(config)?;
    let dropped = client
        .edit_message(conversation_id, message_id, html, remove_images)
        .await?;
    print_success("Message edited");
    if !dropped.is_empty() {
        print_warning(&format!("No longer mentioned: {}", dropped.join(", ")));
    }
    Ok(())
}

async fn delete(config: &Config, chat_id: &str, message_id: &str) -> Result<()> {
    let client = TeamsClient::new(config)?;
    client.delete_message(chat_id, message_id).await?;
    print_success("Message deleted");
    Ok(())
}

async fn react(
    config: &Config,
    chat_id: &str,
    message_id: &str,
    reaction: &str,
    remove: bool,
) -> Result<()> {
    let client = TeamsClient::new(config)?;
    client
        .send_reaction(chat_id, message_id, reaction, remove)
        .await?;
    if remove {
        print_success("Reaction removed");
    } else {
        print_success("Reaction added");
    }
    Ok(())
}

async fn mentions(config: &Config, limit: usize, format: OutputFormat) -> Result<()> {
    let client = TeamsClient::new(config)?;
    let me = client.get_me().await?;
    let my_id = me.id.clone();

    let details = client.get_user_details().await?;

    let mut all_mentions: Vec<MentionJson> = Vec::new();

    for chat in &details.chats {
        if let Ok(convs) = client.get_conversations(&chat.id, None).await {
            for msg in convs.messages.iter().take(limit) {
                // Check if this is a user message
                if msg.message_type.as_deref() != Some("RichText/Html")
                    && msg.message_type.as_deref() != Some("Text")
                {
                    continue;
                }

                // Check if message content contains an @mention of current user
                let content = msg.content.as_deref().unwrap_or("");

                // Look for <at id="user_mri"> pattern or user ID in content
                let is_mentioned = content.contains(&format!("8:orgid:{}", my_id))
                    || content.contains(&format!("id=\"8:orgid:{}\"", my_id))
                    || content.to_lowercase().contains(&format!(
                        "@{}",
                        me.display_name.as_deref().unwrap_or("").to_lowercase()
                    ));

                if is_mentioned {
                    let chat_name = chat
                        .title
                        .clone()
                        .unwrap_or_else(|| "Direct Chat".to_string());

                    all_mentions.push(MentionJson {
                        chat_id: chat.id.clone(),
                        chat_name: chat_name.clone(),
                        message_id: msg.id.clone().unwrap_or_default(),
                        from: msg
                            .im_display_name
                            .clone()
                            .or(msg.from.clone())
                            .unwrap_or_else(|| "Unknown".to_string()),
                        time: msg.original_arrival_time.clone().unwrap_or_default(),
                        content: strip_html(content),
                    });
                }
            }
        }
    }

    if all_mentions.is_empty() {
        println!("No mentions found.");
        return Ok(());
    }

    match format {
        OutputFormat::Json => {
            print_single(&all_mentions, format);
        }
        _ => {
            let rows: Vec<MentionRow> = all_mentions
                .into_iter()
                .map(|m| MentionRow {
                    chat: truncate(&m.chat_name, 20),
                    from: truncate(&m.from, 15),
                    time: m.time,
                    content: truncate(&m.content, 40),
                    message_id: m.message_id,
                })
                .collect();

            print_output(&rows, format);
        }
    }

    Ok(())
}

async fn files(config: &Config, chat_id: &str, limit: usize, format: OutputFormat) -> Result<()> {
    let client = TeamsClient::new(config)?;
    let convs = client.get_conversations(chat_id, None).await?;

    let mut all_files: Vec<FileJson> = Vec::new();

    for msg in convs.messages.iter().take(limit) {
        if let Some(props) = &msg.properties {
            if let Some(files) = &props.files {
                for file in files {
                    all_files.push(FileJson {
                        chat_id: chat_id.to_string(),
                        message_id: msg.id.clone().unwrap_or_default(),
                        file_name: file
                            .file_name
                            .clone()
                            .unwrap_or_else(|| "Unknown".to_string()),
                        file_type: file.file_type.clone().unwrap_or_else(|| "-".to_string()),
                        file_url: file.object_url.clone().unwrap_or_default(),
                        share_url: file
                            .file_info
                            .as_ref()
                            .and_then(|info| info.share_url.clone()),
                    });
                }
            }
        }
    }

    if all_files.is_empty() {
        println!("No files found in this chat.");
        return Ok(());
    }

    match format {
        OutputFormat::Json => {
            print_single(&all_files, format);
        }
        _ => {
            let rows: Vec<FileRow> = all_files
                .into_iter()
                .map(|f| FileRow {
                    name: truncate(&f.file_name, 30),
                    file_type: f.file_type,
                    url: truncate(&f.file_url, 40),
                    message_id: f.message_id,
                })
                .collect();

            print_output(&rows, format);
        }
    }

    Ok(())
}

async fn download_file(
    config: &Config,
    chat_id: &str,
    file_id: &str,
    output: Option<String>,
) -> Result<()> {
    let client = TeamsClient::new(config)?;

    // If file_id looks like a URL, download directly
    let (file_url, name) = if file_id.starts_with("http") {
        (file_id.to_string(), None)
    } else {
        // Search for the file in messages
        let convs = client.get_conversations(chat_id, None).await?;
        convs
            .messages
            .iter()
            .filter_map(|msg| msg.properties.as_ref()?.files.as_ref())
            .flatten()
            .filter(|file| {
                file.id.as_deref() == Some(file_id) || file.item_id.as_deref() == Some(file_id)
            })
            .find_map(|file| Some((file.download_url()?.to_string(), file.file_name.clone())))
            .ok_or_else(|| anyhow::anyhow!("File not found: {}", file_id))?
    };

    let (content_type, bytes) = client.download_sharepoint_file(&file_url).await?;

    if output.as_deref() == Some("-") {
        use std::io::Write;
        io::stdout().write_all(&bytes)?;
        io::stdout().flush()?;
    } else {
        let output_path = output.unwrap_or_else(|| {
            // A share link ends in an opaque ID, so the message's name wins.
            // It is chosen by the sender, so only its last component is kept.
            let name = name.as_deref().unwrap_or(&file_url);
            name.split(['/', '\\'])
                .next_back()
                .unwrap_or("downloaded_file")
                .split('?')
                .next()
                .unwrap_or("downloaded_file")
                .to_string()
        });

        std::fs::write(&output_path, &bytes)?;
        print_success(&format!(
            "Downloaded {} ({}, {} bytes)",
            output_path,
            content_type,
            bytes.len()
        ));
    }

    Ok(())
}

async fn images(
    config: &Config,
    chat_id: &str,
    message_id: Option<String>,
    limit: usize,
    format: OutputFormat,
) -> Result<()> {
    let client = TeamsClient::new(config)?;

    let convs = if let Some(msg_id) = message_id {
        // Parse message ID to u64 if possible
        let msg_id_num = msg_id.parse::<u64>().ok();
        client.get_conversations(chat_id, msg_id_num).await?
    } else {
        client.get_conversations(chat_id, None).await?
    };

    let mut all_images: Vec<ImageJson> = Vec::new();

    for msg in convs.messages.iter().take(limit) {
        if msg.message_type.as_deref() != Some("RichText/Html")
            && msg.message_type.as_deref() != Some("Text")
        {
            continue;
        }

        let content = msg.content.as_deref().unwrap_or("");

        // Extract image URLs from <img> tags
        let img_urls = extract_image_urls(content);

        for url in img_urls {
            all_images.push(ImageJson {
                chat_id: chat_id.to_string(),
                message_id: msg.id.clone().unwrap_or_default(),
                image_url: url,
                from: msg
                    .im_display_name
                    .clone()
                    .or(msg.from.clone())
                    .unwrap_or_else(|| "Unknown".to_string()),
                time: msg.original_arrival_time.clone().unwrap_or_default(),
            });
        }
    }

    if all_images.is_empty() {
        println!("No images found in this chat.");
        return Ok(());
    }

    match format {
        OutputFormat::Json => {
            print_single(&all_images, format);
        }
        _ => {
            let rows: Vec<ImageRow> = all_images
                .into_iter()
                .map(|i| ImageRow {
                    url: truncate(&i.image_url, 60),
                    from: truncate(&i.from, 15),
                    time: i.time,
                    message_id: i.message_id,
                })
                .collect();

            print_output(&rows, format);
        }
    }

    Ok(())
}

fn extract_image_urls(content: &str) -> Vec<String> {
    let mut urls = Vec::new();

    // Simple regex-like extraction of src attributes from img tags
    let mut remaining = content;
    while let Some(img_start) = remaining.find("<img") {
        remaining = &remaining[img_start..];

        if let Some(src_start) = remaining.find("src=\"") {
            let src_content = &remaining[src_start + 5..];
            if let Some(src_end) = src_content.find('"') {
                let url = &src_content[..src_end];
                // Only include AMS URLs or other image URLs
                if url.contains("ams")
                    || url.contains("teams.microsoft.com")
                    || url.contains("blob")
                    || url.starts_with("http")
                {
                    // Decode HTML entities in URL
                    let decoded_url = url
                        .replace("&amp;", "&")
                        .replace("&lt;", "<")
                        .replace("&gt;", ">");
                    urls.push(decoded_url);
                }
            }
        }

        // Move past this img tag
        if let Some(end) = remaining.find('>') {
            remaining = &remaining[end + 1..];
        } else {
            break;
        }
    }

    urls
}

async fn download_image(config: &Config, image_url: &str, output: Option<String>) -> Result<()> {
    let client = TeamsClient::new(config)?;

    let (content_type, bytes) = client.download_ams_image(image_url).await?;

    let extension = match content_type.as_str() {
        "image/png" => "png",
        "image/jpeg" | "image/jpg" => "jpg",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => "png",
    };

    let output_path =
        output.unwrap_or_else(|| format!("image_{}.{}", chrono::Utc::now().timestamp(), extension));

    std::fs::write(&output_path, &bytes)?;
    print_success(&format!(
        "Downloaded {} ({}, {} bytes)",
        output_path,
        content_type,
        bytes.len()
    ));

    Ok(())
}

async fn reactions(
    config: &Config,
    chat_id: &str,
    message_id: &str,
    format: OutputFormat,
) -> Result<()> {
    let client = TeamsClient::new(config)?;

    // Anchored on the message rather than reading the whole conversation to
    // find it. A client refreshing one message's reactions calls this on every
    // update, and paying for two hundred messages each time is most of the cost.
    let convs = client
        .get_conversations_page(chat_id, message_id.parse::<u64>().ok(), REACTION_PAGE)
        .await?;

    // Find the specific message
    let message = convs
        .messages
        .iter()
        .find(|m| m.id.as_deref() == Some(message_id));

    let Some(msg) = message else {
        print_error(&format!("Message not found: {}", message_id));
        return Ok(());
    };

    let mut all_reactions: Vec<ReactionJson> = Vec::new();

    if let Some(props) = &msg.properties {
        if let Some(emotions) = &props.emotions {
            for emotion in emotions {
                let emote = crate::api::emoji::custom_emote(&emotion.key);
                for user in &emotion.users {
                    all_reactions.push(ReactionJson {
                        reaction: emotion.key.clone(),
                        label: crate::api::emoji::label(&emotion.key),
                        object_id: emote.as_ref().map(|e| e.object_id.to_string()),
                        user_mri: user.mri.clone(),
                        user_name: None, // Could resolve user names if needed
                        timestamp: user.time,
                    });
                }
            }
        }
    }

    if all_reactions.is_empty() {
        // An empty list, not a sentence: a caller reading the JSON stream has
        // to be able to parse "nobody reacted" like any other answer.
        match format {
            OutputFormat::Json => print_single(&all_reactions, format),
            _ => println!("No reactions on this message."),
        }
        return Ok(());
    }

    match format {
        OutputFormat::Json => {
            print_single(&all_reactions, format);
        }
        _ => {
            let rows: Vec<ReactionRow> = all_reactions
                .into_iter()
                .map(|r| {
                    // Extract user ID from MRI (8:orgid:uuid -> uuid)
                    let user_display = r
                        .user_mri
                        .strip_prefix("8:orgid:")
                        .unwrap_or(&r.user_mri)
                        .to_string();

                    // Convert timestamp to readable time
                    let time = chrono::DateTime::from_timestamp_millis(r.timestamp as i64)
                        .map(|dt| dt.format("%Y-%m-%d %H:%M").to_string())
                        .unwrap_or_else(|| r.timestamp.to_string());

                    ReactionRow {
                        reaction: r.label,
                        user: truncate(&user_display, 36),
                        time,
                    }
                })
                .collect();

            print_output(&rows, format);
        }
    }

    Ok(())
}

/// How many messages to ask for around the one being read. The service anchors
/// the page on it, so a handful is enough and a hundred and ninety-nine of them
/// would be thrown away.
const REACTION_PAGE: usize = 4;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cli::{Cli, Commands};
    use clap::Parser;

    fn chat_with(members: &[(&str, &str)]) -> Chat {
        serde_json::from_value(serde_json::json!({
            "id": "19:a_b@unq.gbl.spaces",
            "members": members
                .iter()
                .map(|(mri, id)| serde_json::json!({"mri": mri, "objectId": id}))
                .collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    /// An app added to a 1:1 chat made `--to` miss it and try to create one.
    #[test]
    fn a_one_on_one_chat_still_matches_with_apps_in_it() {
        let chat = chat_with(&[
            ("8:orgid:me", "me"),
            ("8:orgid:her", "her"),
            ("28:app-1", "app-1"),
            ("28:app-2", "app-2"),
        ]);
        assert!(is_one_on_one_with(&chat, "her", "me"));
        assert!(!is_one_on_one_with(&chat, "app-1", "me"));
    }

    #[test]
    fn a_group_chat_is_not_a_one_on_one_chat() {
        let chat = chat_with(&[
            ("8:orgid:me", "me"),
            ("8:orgid:her", "her"),
            ("8:orgid:him", "him"),
        ]);
        assert!(!is_one_on_one_with(&chat, "her", "me"));
    }

    /// Scripts read this output and assume every row is someone talking.
    #[test]
    fn the_default_selection_is_human_messages_only() {
        let default = [MessageKind::Text];
        assert!(wants_message(&default, Some("RichText/Html")));
        assert!(wants_message(&default, Some("Text")));
        assert!(!wants_message(&default, Some("ThreadActivity/AddMember")));
        assert!(!wants_message(&default, Some("Event/Call")));
    }

    #[test]
    fn system_messages_come_in_when_asked_for() {
        let selected = [MessageKind::Text, MessageKind::ThreadActivity];
        assert!(wants_message(&selected, Some("ThreadActivity/TopicUpdate")));
        assert!(wants_message(&selected, Some("RichText/Html")));
        assert!(!wants_message(&selected, Some("Event/Call")));

        // `all` also covers the types we do not group.
        assert!(wants_message(&[MessageKind::All], Some("Event/Call")));
        assert!(wants_message(
            &[MessageKind::All],
            Some("RichText/Media_Card")
        ));
        assert!(!wants_message(
            &[MessageKind::Event],
            Some("RichText/Media_Card")
        ));
    }

    #[test]
    fn types_parses_a_comma_separated_list() {
        let cli = Cli::try_parse_from([
            "squads-cli",
            "chats",
            "messages",
            "19:x@thread.v2",
            "--types",
            "text,thread_activity",
        ])
        .expect("flag should parse");
        let Commands::Chats(ChatsCommand {
            command: ChatsSubcommand::Messages { types, .. },
        }) = cli.command
        else {
            panic!("expected chats messages");
        };
        assert_eq!(types, [MessageKind::Text, MessageKind::ThreadActivity]);
    }

    #[test]
    fn a_limit_sizes_the_fetch_and_no_limit_keeps_the_whole_page() {
        // Spare room for the call records dropped after the fetch.
        assert_eq!(page_for(60), 80);
        assert_eq!(page_for(1), 21);
        // Never more than the service hands back anyway.
        assert_eq!(page_for(500), DEFAULT_PAGE_SIZE);
        assert_eq!(page_for(usize::MAX), DEFAULT_PAGE_SIZE);

        let cli = Cli::try_parse_from(["squads-cli", "chats", "messages", "19:x@thread.v2"])
            .expect("no --limit should parse");
        let Commands::Chats(ChatsCommand {
            command: ChatsSubcommand::Messages { limit, .. },
        }) = cli.command
        else {
            panic!("expected chats messages");
        };
        assert_eq!(limit, None);
    }

    #[test]
    fn read_takes_an_optional_message_id() {
        let cli = Cli::try_parse_from(["squads-cli", "chats", "read", "19:x@thread.v2"])
            .expect("no --message-id should parse");
        let Commands::Chats(ChatsCommand {
            command:
                ChatsSubcommand::Read {
                    chat_id,
                    message_id,
                },
        }) = cli.command
        else {
            panic!("expected chats read");
        };
        assert_eq!(chat_id, "19:x@thread.v2");
        // Nothing named, so the command looks the newest message up itself.
        assert_eq!(message_id, None);

        let cli = Cli::try_parse_from([
            "squads-cli",
            "chats",
            "read",
            "19:x@thread.v2",
            "--message-id",
            "1700000000000",
        ])
        .expect("flag should parse");
        let Commands::Chats(ChatsCommand {
            command: ChatsSubcommand::Read { message_id, .. },
        }) = cli.command
        else {
            panic!("expected chats read");
        };
        assert_eq!(message_id.as_deref(), Some("1700000000000"));
    }
}
