use anyhow::Result;
use clap::{Args, ValueEnum};
use colored::Colorize;
use std::collections::HashSet;
use std::time::Duration;

use crate::api::{SessionEnd, TeamsClient, TrouterEvent, TrouterMessage};
use crate::cache::{Cache, PRESENCE_USERS_FILE};
use crate::cli::utils::{strip_html, truncate};
use crate::config::Config;
use crate::types::UserDetails;

#[derive(Args, Debug)]
pub struct WatchCommand {
    /// What to watch
    #[arg(short, long, value_enum, default_value = "all")]
    pub source: WatchSource,

    /// Poll interval in seconds
    #[arg(short, long, default_value = "10")]
    pub interval: u64,

    /// Enable desktop notifications
    #[arg(short, long)]
    pub notify: bool,

    /// Only show notifications, don't print to terminal
    #[arg(long)]
    pub quiet: bool,

    /// Specific chat ID to watch (can be repeated)
    #[arg(long)]
    pub chat: Vec<String>,

    /// Use real-time push (Trouter websocket) instead of polling. Chats only.
    #[arg(short, long)]
    pub push: bool,

    /// Emit each new message as a JSON line (for scripts / agents). Implies --push.
    #[arg(long)]
    pub json: bool,

    /// Event kinds to put on the --json stream, comma separated. Messages only by default.
    #[arg(long, value_enum, value_delimiter = ',', default_value = "message")]
    pub events: Vec<WatchEvent>,

    /// Also stream what you sent yourself, from this or any other device.
    #[arg(long)]
    pub include_self: bool,

    /// Count this watch as one of your Teams clients, so colleagues see you
    /// available while it runs. Implies --push.
    #[arg(long)]
    pub report_activity: bool,
}

/// An event kind the --json stream can carry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum WatchEvent {
    /// A new chat message
    #[value(name = "message")]
    Message,
    /// An edit, or a reaction landing on a message
    #[value(name = "message_update", alias = "message-update")]
    MessageUpdate,
    /// Someone is typing in a chat
    #[value(name = "typing")]
    Typing,
    /// Someone moved their read marker in a chat
    #[value(name = "read")]
    Read,
    /// Your own unread state for a chat changed
    #[value(name = "unread")]
    Unread,
    /// Events were dropped and the consumer has to resync
    #[value(name = "message_loss", alias = "message-loss")]
    MessageLoss,
    /// A user's availability changed
    #[value(name = "presence")]
    Presence,
    /// Every kind above
    #[value(name = "all")]
    All,
}

#[derive(Debug, Clone, Copy, ValueEnum, Default)]
pub enum WatchSource {
    /// Watch both Teams messages and emails
    #[default]
    All,
    /// Watch only Teams messages
    Chats,
    /// Watch only emails
    Mail,
}

pub async fn execute(cmd: WatchCommand, config: &Config) -> Result<()> {
    let client = TeamsClient::new(config)?;

    // --json is a push-only output mode; imply push so it never silently no-ops.
    if cmd.push || cmd.json || cmd.report_activity {
        if cmd.report_activity {
            client.report_activity();
        }
        return watch_push(&client, &cmd).await;
    }

    // Get current user profile to avoid notifying on own messages
    let me = client.get_me().await.ok();
    let my_id = me.as_ref().map(|p| format!("8:orgid:{}", p.id));

    println!("{}", "Starting watch mode...".cyan().bold());
    println!(
        "Polling every {} seconds. Press Ctrl+C to stop.",
        cmd.interval
    );
    if cmd.notify {
        println!("Desktop notifications: {}", "enabled".green());
    }
    println!();

    // Track seen message/email IDs to avoid duplicates
    let mut seen_messages: HashSet<String> = HashSet::new();
    let mut seen_emails: HashSet<String> = HashSet::new();

    // Initial load to populate seen items
    if matches!(cmd.source, WatchSource::All | WatchSource::Chats) {
        if let Ok(details) = client.get_user_details().await {
            for chat in &details.chats {
                if !cmd.chat.is_empty() && !cmd.chat.contains(&chat.id) {
                    continue;
                }
                if let Ok(convs) = client.get_conversations(&chat.id, None).await {
                    for msg in convs.messages {
                        if let Some(id) = &msg.id {
                            seen_messages.insert(id.clone());
                        }
                    }
                }
            }
        }
    }

    if matches!(cmd.source, WatchSource::All | WatchSource::Mail) {
        if let Ok(emails) = client.get_mail_messages(Some("inbox"), 50, None).await {
            for email in emails.value {
                if let Some(id) = &email.id {
                    seen_emails.insert(id.clone());
                }
            }
        }
    }

    if !cmd.quiet {
        println!(
            "{}",
            "Initial sync complete. Watching for new items...".dimmed()
        );
        println!();
    }

    // Main watch loop
    loop {
        tokio::time::sleep(Duration::from_secs(cmd.interval)).await;

        // Check for new chat messages
        if matches!(cmd.source, WatchSource::All | WatchSource::Chats) {
            check_new_messages(&client, &mut seen_messages, &cmd, my_id.as_deref()).await;
        }

        // Check for new emails
        if matches!(cmd.source, WatchSource::All | WatchSource::Mail) {
            check_new_emails(&client, &mut seen_emails, &cmd).await;
        }
    }
}

async fn check_new_messages(
    client: &TeamsClient,
    seen: &mut HashSet<String>,
    cmd: &WatchCommand,
    my_id: Option<&str>,
) {
    let details = match client.get_user_details().await {
        Ok(d) => d,
        Err(_) => return,
    };

    for chat in &details.chats {
        // Filter by specific chat if specified
        if !cmd.chat.is_empty() && !cmd.chat.contains(&chat.id) {
            continue;
        }

        let convs = match client.get_conversations(&chat.id, None).await {
            Ok(c) => c,
            Err(_) => continue,
        };

        for msg in convs.messages {
            let msg_id = match &msg.id {
                Some(id) => id.clone(),
                None => continue,
            };

            if seen.contains(&msg_id) {
                continue;
            }

            seen.insert(msg_id);

            if skips_own(
                my_id,
                msg.from.as_deref().unwrap_or_default(),
                cmd.include_self,
            ) {
                continue;
            }

            // Skip non-user messages
            if msg.message_type.as_deref() != Some("RichText/Html")
                && msg.message_type.as_deref() != Some("Text")
            {
                continue;
            }

            let sender = msg
                .im_display_name
                .or(msg.from.clone())
                .unwrap_or_else(|| "Unknown".to_string());

            let content = msg.content.map(|c| strip_html(&c)).unwrap_or_default();

            let chat_name = chat
                .title
                .clone()
                .unwrap_or_else(|| "Direct Chat".to_string());

            let time = chrono::Local::now().format("%H:%M:%S").to_string();

            if !cmd.quiet {
                println!(
                    "{} 💬 {} {}",
                    format!("[{}]", time).dimmed(),
                    format!("{}:", sender).cyan().bold(),
                    truncate(&content, 80)
                );
                println!("   {}", format!("in {}", chat_name).dimmed());
            }

            if cmd.notify {
                send_notification(
                    &format!("Teams: {}", sender),
                    &truncate(&content, 100),
                    "teams",
                );
            }
        }
    }
}

async fn check_new_emails(client: &TeamsClient, seen: &mut HashSet<String>, cmd: &WatchCommand) {
    let emails = match client.get_mail_messages(Some("inbox"), 20, None).await {
        Ok(e) => e,
        Err(_) => return,
    };

    for email in emails.value {
        let email_id = match &email.id {
            Some(id) => id.clone(),
            None => continue,
        };

        if seen.contains(&email_id) {
            continue;
        }

        seen.insert(email_id);

        // Only notify for unread emails
        if email.is_read == Some(true) {
            continue;
        }

        let sender = email
            .from
            .as_ref()
            .map(|f| {
                f.email_address
                    .name
                    .clone()
                    .unwrap_or_else(|| f.email_address.address.clone())
            })
            .unwrap_or_else(|| "Unknown".to_string());

        let subject = email
            .subject
            .clone()
            .unwrap_or_else(|| "(No subject)".to_string());

        let time = chrono::Local::now().format("%H:%M:%S").to_string();

        if !cmd.quiet {
            println!(
                "{} 📧 {} {}",
                format!("[{}]", time).dimmed(),
                format!("{}:", sender).yellow().bold(),
                truncate(&subject, 60)
            );
        }

        if cmd.notify {
            send_notification(
                &format!("Email: {}", sender),
                &truncate(&subject, 100),
                "mail",
            );
        }
    }
}

/// Real-time push watch via the Trouter websocket, with auto-reconnect.
async fn watch_push(client: &TeamsClient, cmd: &WatchCommand) -> Result<()> {
    use std::io::Write;

    let me = client.get_me().await.ok();
    let my_mri = me.as_ref().map(|p| format!("8:orgid:{}", p.id));

    if matches!(cmd.source, WatchSource::Mail) {
        eprintln!("note: --push is chats-only; --source mail is ignored");
    }

    if !cmd.json && cmd.events.as_slice() != [WatchEvent::Message] {
        eprintln!("note: --events shapes the --json stream only");
    }

    // Presence only arrives for users we asked for, so nothing is subscribed
    // unless the stream carries presence. Alongside the socket rather than
    // before it: resolving the list costs a chat-list fetch, and waiting on
    // that held every other event back by five seconds.
    let presence = async {
        if cmd.json && wants(&cmd.events, WatchEvent::Presence) {
            subscribe_presence(client, my_mri.as_deref()).await;
        }
    };

    // Message ids already delivered this session. See the dedup step below.
    let mut seen: HashSet<String> = HashSet::new();

    if !cmd.json {
        println!(
            "{}",
            "Starting push watch (Trouter real-time)...".cyan().bold()
        );
        if cmd.notify {
            println!("Desktop notifications: {}", "enabled".green());
        }
        println!("Connected. Waiting for messages. Press Ctrl+C to stop.");
        println!();
    }

    let debug = std::env::var("SQUADS_TROUTER_DEBUG").is_ok();
    let mut backoff = BACKOFF_MIN;
    let listen = async {
        loop {
            let res = client
                .trouter_listen(|ev: TrouterEvent| {
                    let kind = event_kind(&ev);
                    // Each skip says why, so an event that never printed can be told
                    // apart from one that never arrived.
                    let skip = |reason: &str| {
                        if debug {
                            eprintln!("[watch] skipped {kind:?}: {reason}");
                        }
                    };
                    // The terminal output is messages only; --events widens the json stream.
                    let wanted = if cmd.json {
                        wants(&cmd.events, kind)
                    } else {
                        kind == WatchEvent::Message
                    };
                    if !wanted {
                        skip("not selected");
                        return;
                    }
                    if let TrouterEvent::NewMessage(m) | TrouterEvent::MessageUpdate(m) = &ev {
                        if skips_own(my_mri.as_deref(), &m.from_mri, cmd.include_self) {
                            skip("own message");
                            return;
                        }
                    }
                    // optional chat filter, on the events that belong to a chat
                    if let Some(chat_id) = event_chat_id(&ev) {
                        if !cmd.chat.is_empty() && !cmd.chat.iter().any(|c| c == chat_id) {
                            skip("chat filtered out");
                            return;
                        }
                    }
                    // Dedup and the empty-content check are for new messages only. An edit
                    // reuses the message id, so deduping updates would swallow every edit.
                    if let TrouterEvent::NewMessage(m) = &ev {
                        // Trouter redelivers un-acked events and replays recent messages.
                        if !m.message_id.is_empty() && !seen.insert(m.message_id.clone()) {
                            skip("already delivered");
                            return;
                        }
                        let key = format!("{}#{}", m.chat_id, m.client_message_id);
                        if !m.client_message_id.is_empty() && !seen.insert(key) {
                            skip("repeat of a message already delivered");
                            return;
                        }
                        if seen.len() > 10_000 {
                            seen.clear();
                        }
                        // A picture or a file on its own has no text, and is still news to
                        // a window. The terminal has nothing to print for it.
                        let shows = cmd.json && m.has_media();
                        if !shows && strip_html(&m.content).trim().is_empty() {
                            skip("empty after html strip");
                            return;
                        }
                    }

                    if cmd.json {
                        let line = event_line(&ev, &chrono::Utc::now().to_rfc3339());
                        println!("{}", serde_json::to_string(&line).unwrap_or_default());
                        let _ = std::io::stdout().flush();
                    } else if !cmd.quiet {
                        if let TrouterEvent::NewMessage(m) = &ev {
                            let time = chrono::Local::now().format("%H:%M:%S").to_string();
                            println!(
                                "{} 💬 {} {}",
                                format!("[{}]", time).dimmed(),
                                format!("{}:", m.from).cyan().bold(),
                                truncate(&strip_html(&m.content), 80)
                            );
                        }
                    }

                    if cmd.notify {
                        if let TrouterEvent::NewMessage(m) = &ev {
                            send_notification(
                                &format!("Teams: {}", m.from),
                                &truncate(&strip_html(&m.content), 100),
                                "teams",
                            );
                        }
                    }
                })
                .await;

            let end = match res {
                Ok(end) => PushEnd::Session(end),
                Err(e) => {
                    eprintln!("push connection error: {e}");
                    if is_transport_error(&e) {
                        PushEnd::Transport
                    } else {
                        PushEnd::Failed
                    }
                }
            };
            let (wait, next) = next_backoff(backoff, end);
            backoff = next;
            if debug {
                eprintln!("[watch] push session ended ({end:?}), reconnecting in {wait}s");
            }
            if wait > 0 {
                tokio::time::sleep(Duration::from_secs(wait)).await;
            }
        }
    };

    let run = async {
        tokio::join!(presence, listen);
    };
    if !cmd.report_activity {
        run.await;
        return Ok(());
    }
    tokio::select! {
        _ = run => {}
        _ = shutdown_signal() => {
            // Capped: a quit that hangs on the network is worse than a dot
            // that lingers for a few minutes.
            let gone = tokio::time::timeout(Duration::from_secs(3), client.delete_presence_endpoint());
            match gone.await {
                Ok(Ok(())) => {}
                Ok(Err(e)) => eprintln!("presence endpoint not removed: {e}"),
                Err(_) => eprintln!("presence endpoint not removed: timed out"),
            }
        }
    }
    Ok(())
}

/// Ctrl+C in a terminal, or SIGTERM from a parent app quitting.
async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{signal, SignalKind};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// How many users one presence subscription covers. Teams sends a frame per
/// change, so a long list is a lot of traffic for little gain.
const PRESENCE_MAX_USERS: usize = 100;

/// Subscribe to the presence of the people we chat with. The client re-sends
/// the list after every reconnect, so this runs once.
///
/// The list last run used goes out first: resolving a fresh one costs a
/// chat-list fetch of several seconds, and the people you chat with are much
/// the same from one run to the next. The fresh list follows and replaces it,
/// which is what picks up anyone new.
async fn subscribe_presence(client: &TeamsClient, my_mri: Option<&str>) {
    let remembered = remembered_presence_users();
    if !remembered.is_empty() {
        client.subscribe_presence(remembered.clone()).await;
    }

    let details = match client.get_user_details().await {
        Ok(details) => details,
        Err(e) => {
            eprintln!("note: presence subscription skipped, no chat list: {e}");
            return;
        }
    };
    let users = presence_user_ids(&details, my_mri, PRESENCE_MAX_USERS);
    if users.is_empty() {
        eprintln!("note: no one to subscribe to, presence will stay silent");
        return;
    }
    remember_presence_users(&users);
    // Teams replies to a subscription with everyone's state, so re-sending an
    // unchanged list is a burst of frames saying nothing new.
    if users == remembered {
        return;
    }
    client.subscribe_presence(users).await;
}

/// Who the last run subscribed to. Empty on a first run, and on any failure to
/// read: this only ever saves a wait.
fn remembered_presence_users() -> Vec<String> {
    Cache::new()
        .ok()
        .and_then(|c| c.load(PRESENCE_USERS_FILE).ok().flatten())
        .unwrap_or_default()
}

fn remember_presence_users(users: &[String]) {
    if let Ok(cache) = Cache::new() {
        let _ = cache.save(PRESENCE_USERS_FILE, &users.to_vec());
    }
}

/// Users to watch, one-on-one partners first: those are the ones a client shows
/// a presence dot next to. Group members fill whatever room is left.
fn presence_user_ids(details: &UserDetails, my_mri: Option<&str>, cap: usize) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for one_on_one in [true, false] {
        for chat in &details.chats {
            if chat.is_conversation_deleted == Some(true) {
                continue;
            }
            if chat.is_one_on_one.unwrap_or(false) != one_on_one {
                continue;
            }
            for member in &chat.members {
                if Some(member.mri.as_str()) == my_mri {
                    continue;
                }
                // Presence is an org service: a federated or bot mri has none.
                let Some(id) = member.mri.strip_prefix("8:orgid:") else {
                    continue;
                };
                if id.is_empty() || !seen.insert(id.to_string()) {
                    continue;
                }
                ids.push(id.to_string());
                if ids.len() == cap {
                    return ids;
                }
            }
        }
    }
    ids
}

/// True when an event is ours and the caller did not ask for its own traffic.
/// The mri carries the directory id Graph returns, but its case is not
/// guaranteed, so compare without it.
fn skips_own(my_mri: Option<&str>, from_mri: &str, include_self: bool) -> bool {
    if include_self {
        return false;
    }
    my_mri.is_some_and(|me| me.eq_ignore_ascii_case(from_mri))
}

/// True when the stream was asked for this kind.
fn wants(selected: &[WatchEvent], kind: WatchEvent) -> bool {
    selected.contains(&WatchEvent::All) || selected.contains(&kind)
}

/// The kind of an incoming event. Never `All`.
fn event_kind(ev: &TrouterEvent) -> WatchEvent {
    match ev {
        TrouterEvent::NewMessage(_) => WatchEvent::Message,
        TrouterEvent::MessageUpdate(_) => WatchEvent::MessageUpdate,
        TrouterEvent::Typing { .. } => WatchEvent::Typing,
        TrouterEvent::ReadHorizon { .. } => WatchEvent::Read,
        TrouterEvent::Unread { .. } => WatchEvent::Unread,
        TrouterEvent::MessageLoss => WatchEvent::MessageLoss,
        TrouterEvent::Presence { .. } => WatchEvent::Presence,
    }
}

/// The chat an event belongs to, when it belongs to one. Presence and message
/// loss are account-wide, so --chat must not hide them.
fn event_chat_id(ev: &TrouterEvent) -> Option<&str> {
    match ev {
        TrouterEvent::NewMessage(m) | TrouterEvent::MessageUpdate(m) => Some(&m.chat_id),
        TrouterEvent::Typing { chat_id, .. }
        | TrouterEvent::ReadHorizon { chat_id, .. }
        | TrouterEvent::Unread { chat_id, .. } => Some(chat_id),
        TrouterEvent::MessageLoss | TrouterEvent::Presence { .. } => None,
    }
}

/// One line of the --json stream. The clock is a parameter so the mapping stays
/// pure and can be tested.
fn event_line(ev: &TrouterEvent, time: &str) -> serde_json::Value {
    match ev {
        TrouterEvent::NewMessage(m) => message_line("message", m, time),
        TrouterEvent::MessageUpdate(m) => message_line("message_update", m, time),
        TrouterEvent::Typing {
            chat_id,
            from,
            from_mri,
        } => serde_json::json!({
            "event": "typing",
            "chat_id": chat_id,
            // Teams sends most Control/Typing frames with no display name.
            "from": from,
            // Who is typing, which may be you on another device.
            "from_mri": from_mri,
            "time": time,
            "source": "push",
        }),
        TrouterEvent::ReadHorizon {
            chat_id,
            from_mri,
            read_upto,
        } => serde_json::json!({
            "event": "read",
            "chat_id": chat_id,
            // Who read it. Empty when Teams sent a horizon naming nobody.
            "from_mri": from_mri,
            // How far they have read, as a message id, so a message you sent
            // can tell whether it is behind their marker. A string, like every
            // other message id on this stream.
            "read_upto": read_upto.to_string(),
            "time": time,
            "source": "push",
        }),
        TrouterEvent::Unread { chat_id, unread } => serde_json::json!({
            "event": "unread",
            "chat_id": chat_id,
            // What your read marker says now, not what anyone else has seen.
            "unread": unread,
            "time": time,
            "source": "push",
        }),
        TrouterEvent::MessageLoss => serde_json::json!({
            "event": "message_loss",
            "time": time,
            "source": "push",
        }),
        TrouterEvent::Presence {
            user_id,
            availability,
        } => serde_json::json!({
            "event": "presence",
            "user_id": user_id,
            "availability": availability,
            "time": time,
            "source": "push",
        }),
    }
}

/// The message shape, unchanged since the first --json release apart from `event`.
/// Adding or renaming a field here breaks every consumer.
/// When Teams took the message, read out of its id. A message id is the compose
/// time in milliseconds, so a reconnect that replays a backlog does not stamp
/// every message with the moment we happened to read it.
fn composed_at(message_id: &str) -> Option<String> {
    let millis: i64 = message_id.parse().ok()?;
    chrono::DateTime::from_timestamp_millis(millis).map(|t| t.to_rfc3339())
}

fn message_line(event: &str, m: &TrouterMessage, time: &str) -> serde_json::Value {
    let mut line = serde_json::json!({
        "chat_id": m.chat_id,
        "message_id": m.message_id,
        "from": m.from,
        "from_mri": m.from_mri,
        "time": composed_at(&m.message_id).unwrap_or_else(|| time.to_string()),
        "content": strip_html(&m.content),
        // The same message as Teams sent it. `content` flattens a quoted reply
        // into one run of text, which is all a terminal can show but throws
        // away what a window can draw.
        "content_html": m.content,
        "source": "push",
        "event": event,
    });
    // Only when there is something to say, so every other line keeps its shape.
    if !m.files.is_empty() {
        line["files"] = m.files.clone().into();
    }
    if m.deleted {
        line["deleted"] = true.into();
    }
    line
}

/// First pause between push reconnects, in seconds.
const BACKOFF_MIN: u64 = 1;

/// Longest pause between push reconnects, in seconds.
const BACKOFF_MAX: u64 = 60;

/// A transport failure usually means the network is gone, so give it time.
const BACKOFF_TRANSPORT_FLOOR: u64 = 5;

/// Why a push session came back, as far as the retry loop cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PushEnd {
    /// The session ran and ended. How far it got decides the pause.
    Session(SessionEnd),
    /// We could not reach the service at all.
    Transport,
    /// The service or a token refused us.
    Failed,
}

/// Seconds to wait before the next connect, and the backoff to carry forward.
fn next_backoff(backoff: u64, end: PushEnd) -> (u64, u64) {
    let wait = match end {
        // We asked for this close, so there is nothing to wait for.
        PushEnd::Session(SessionEnd::Clean) => return (0, BACKOFF_MIN),
        // The service was talking to us a moment ago. How long the last outage
        // lasted says nothing about this one.
        PushEnd::Session(SessionEnd::Live) => BACKOFF_MIN,
        PushEnd::Session(SessionEnd::NeverLive) | PushEnd::Failed => backoff,
        PushEnd::Transport => backoff.max(BACKOFF_TRANSPORT_FLOOR),
    };
    (wait, (wait * 2).min(BACKOFF_MAX))
}

/// True when we never reached the service: no DNS, no route, no TLS. A protocol
/// or auth error is the service answering, and deserves the usual backoff.
fn is_transport_error(err: &anyhow::Error) -> bool {
    use tokio_tungstenite::tungstenite::error::UrlError;
    use tokio_tungstenite::tungstenite::Error as WsError;
    if let Some(e) = err.downcast_ref::<WsError>() {
        return matches!(
            e,
            WsError::Io(_) | WsError::Tls(_) | WsError::Url(UrlError::UnableToConnect(_))
        );
    }
    if let Some(e) = err.downcast_ref::<reqwest::Error>() {
        return e.is_connect() || e.is_timeout();
    }
    false
}

fn send_notification(title: &str, body: &str, _category: &str) {
    #[cfg(not(target_os = "windows"))]
    {
        let _ = notify_rust::Notification::new()
            .summary(title)
            .body(body)
            .appname("squads-cli")
            .timeout(notify_rust::Timeout::Milliseconds(5000))
            .show();
    }

    #[cfg(target_os = "windows")]
    {
        let _ = notify_rust::Notification::new()
            .summary(title)
            .body(body)
            .appname("squads-cli")
            .show();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A message with every field set, so a test can pin the whole shape.
    fn message() -> TrouterMessage {
        TrouterMessage {
            chat_id: "19:abc@thread.v2".to_string(),
            from_mri: "8:orgid:u1".to_string(),
            from: "Ada Fenwick".to_string(),
            content: "<p>hello <b>you</b></p>".to_string(),
            message_id: "1700000000000".to_string(),
            client_message_id: String::new(),
            message_type: "RichText/Html".to_string(),
            files: Vec::new(),
            deleted: false,
        }
    }

    fn line(ev: &TrouterEvent) -> String {
        serde_json::to_string(&event_line(ev, "2030-01-01T10:00:00+00:00")).unwrap()
    }

    #[test]
    fn a_message_is_timed_by_teams_not_by_us() {
        let m = TrouterMessage {
            chat_id: "19:abc@thread.v2".into(),
            from_mri: "8:orgid:u1".into(),
            from: "Ada Fenwick".into(),
            content: "<p>hi</p>".into(),
            message_id: "1893537901424".into(),
            client_message_id: String::new(),
            message_type: "RichText/Html".into(),
            files: Vec::new(),
            deleted: false,
        };
        let line = message_line("message", &m, "2030-01-02T11:40:43+00:00");
        assert_eq!(line["time"], "2030-01-01T22:45:01.424+00:00");
    }

    #[test]
    fn a_line_names_the_files_and_the_deletion() {
        let mut m = message();
        m.files = vec![serde_json::json!({"fileName": "plan.pdf"})];
        m.deleted = true;
        let line = message_line("message", &m, "2030-01-02T11:40:43+00:00");
        assert_eq!(line["files"][0]["fileName"], "plan.pdf");
        assert_eq!(line["deleted"], true);
    }

    #[test]
    fn a_message_id_that_is_not_a_time_keeps_the_line_time() {
        let m = TrouterMessage {
            chat_id: "19:abc@thread.v2".into(),
            from_mri: "8:orgid:u1".into(),
            from: "Ada Fenwick".into(),
            content: "hi".into(),
            message_id: "not-a-number".into(),
            client_message_id: String::new(),
            message_type: "Text".into(),
            files: Vec::new(),
            deleted: false,
        };
        let line = message_line("message", &m, "2030-01-02T11:40:43+00:00");
        assert_eq!(line["time"], "2030-01-02T11:40:43+00:00");
    }

    #[test]
    fn a_message_keeps_the_published_shape() {
        assert_eq!(
            line(&TrouterEvent::NewMessage(message())),
            r#"{"chat_id":"19:abc@thread.v2","content":"hello you","content_html":"<p>hello <b>you</b></p>","event":"message","from":"Ada Fenwick","from_mri":"8:orgid:u1","message_id":"1700000000000","source":"push","time":"2023-11-14T22:13:20+00:00"}"#
        );
    }

    #[test]
    fn an_update_uses_the_message_shape() {
        assert_eq!(
            line(&TrouterEvent::MessageUpdate(message())),
            r#"{"chat_id":"19:abc@thread.v2","content":"hello you","content_html":"<p>hello <b>you</b></p>","event":"message_update","from":"Ada Fenwick","from_mri":"8:orgid:u1","message_id":"1700000000000","source":"push","time":"2023-11-14T22:13:20+00:00"}"#
        );
    }

    #[test]
    fn an_unread_change_carries_the_chat_and_the_state() {
        assert_eq!(
            line(&TrouterEvent::Unread {
                chat_id: "19:abc@thread.v2".to_string(),
                unread: true,
            }),
            r#"{"chat_id":"19:abc@thread.v2","event":"unread","source":"push","time":"2030-01-01T10:00:00+00:00","unread":true}"#
        );
    }

    #[test]
    fn typing_carries_the_chat_even_with_no_name() {
        assert_eq!(
            line(&TrouterEvent::Typing {
                chat_id: "19:abc@thread.v2".to_string(),
                from: String::new(),
                from_mri: "8:orgid:00000000-0000-0000-0000-00000000ada0".to_string(),
            }),
            r#"{"chat_id":"19:abc@thread.v2","event":"typing","from":"","from_mri":"8:orgid:00000000-0000-0000-0000-00000000ada0","source":"push","time":"2030-01-01T10:00:00+00:00"}"#
        );
    }

    #[test]
    fn a_read_marker_carries_the_chat_who_read_it_and_how_far() {
        assert_eq!(
            line(&TrouterEvent::ReadHorizon {
                chat_id: "19:abc@thread.v2".to_string(),
                from_mri: "8:orgid:u1".to_string(),
                read_upto: 1789374455465,
            }),
            r#"{"chat_id":"19:abc@thread.v2","event":"read","from_mri":"8:orgid:u1","read_upto":"1789374455465","source":"push","time":"2030-01-01T10:00:00+00:00"}"#
        );
    }

    #[test]
    fn message_loss_has_no_payload() {
        assert_eq!(
            line(&TrouterEvent::MessageLoss),
            r#"{"event":"message_loss","source":"push","time":"2030-01-01T10:00:00+00:00"}"#
        );
    }

    #[test]
    fn presence_carries_the_user_and_availability() {
        assert_eq!(
            line(&TrouterEvent::Presence {
                user_id: "u1".to_string(),
                availability: "Away".to_string(),
            }),
            r#"{"availability":"Away","event":"presence","source":"push","time":"2030-01-01T10:00:00+00:00","user_id":"u1"}"#
        );
    }

    #[test]
    fn only_chat_scoped_events_can_be_filtered_by_chat() {
        assert_eq!(
            event_chat_id(&TrouterEvent::NewMessage(message())),
            Some("19:abc@thread.v2")
        );
        assert_eq!(
            event_chat_id(&TrouterEvent::ReadHorizon {
                chat_id: "19:abc@thread.v2".to_string(),
                from_mri: String::new(),
                read_upto: 0,
            }),
            Some("19:abc@thread.v2")
        );
        assert_eq!(event_chat_id(&TrouterEvent::MessageLoss), None);
        assert_eq!(
            event_chat_id(&TrouterEvent::Presence {
                user_id: "u1".to_string(),
                availability: "Away".to_string()
            }),
            None
        );
    }

    fn chat(id: &str, one_on_one: bool, mris: &[&str]) -> crate::types::Chat {
        serde_json::from_value(serde_json::json!({
            "id": id,
            "isOneOnOne": one_on_one,
            "members": mris.iter().map(|mri| serde_json::json!({"mri": mri})).collect::<Vec<_>>(),
        }))
        .unwrap()
    }

    fn details(chats: Vec<crate::types::Chat>) -> UserDetails {
        UserDetails {
            teams: Vec::new(),
            chats,
        }
    }

    #[test]
    fn presence_takes_one_on_one_partners_first() {
        let details = details(vec![
            chat("19:g@thread.v2", false, &["8:orgid:me", "8:orgid:u3"]),
            chat("19:a@unq.gbl.spaces", true, &["8:orgid:me", "8:orgid:u1"]),
            chat("19:b@unq.gbl.spaces", true, &["8:orgid:me", "8:orgid:u2"]),
        ]);
        assert_eq!(
            presence_user_ids(&details, Some("8:orgid:me"), 10),
            vec!["u1", "u2", "u3"]
        );
    }

    #[test]
    fn presence_skips_ourselves_duplicates_and_non_org_members() {
        let details = details(vec![
            chat("19:a@unq.gbl.spaces", true, &["8:orgid:me", "8:orgid:u1"]),
            chat("19:b@unq.gbl.spaces", true, &["8:orgid:me", "8:orgid:u1"]),
            chat("19:c@unq.gbl.spaces", true, &["8:live:outside", "28:bot"]),
        ]);
        assert_eq!(
            presence_user_ids(&details, Some("8:orgid:me"), 10),
            vec!["u1"]
        );
    }

    #[test]
    fn presence_stops_at_the_cap() {
        let details = details(
            (0..10)
                .map(|i| {
                    let mri = format!("8:orgid:u{i}");
                    chat("19:x", true, &[mri.as_str()])
                })
                .collect(),
        );
        assert_eq!(presence_user_ids(&details, None, 3), vec!["u0", "u1", "u2"]);
    }

    #[test]
    fn presence_ignores_deleted_chats() {
        let mut deleted = chat("19:a@unq.gbl.spaces", true, &["8:orgid:u1"]);
        deleted.is_conversation_deleted = Some(true);
        assert!(presence_user_ids(&details(vec![deleted]), None, 10).is_empty());
    }

    #[test]
    fn own_events_are_dropped_by_default() {
        assert!(skips_own(Some("8:orgid:me"), "8:orgid:me", false));
    }

    #[test]
    fn include_self_keeps_our_own_events() {
        assert!(!skips_own(Some("8:orgid:me"), "8:orgid:me", true));
    }

    #[test]
    fn someone_else_is_never_dropped() {
        assert!(!skips_own(Some("8:orgid:me"), "8:orgid:u1", false));
        assert!(!skips_own(Some("8:orgid:me"), "8:orgid:u1", true));
    }

    #[test]
    fn an_unknown_profile_drops_nothing() {
        assert!(!skips_own(None, "8:orgid:me", false));
        assert!(!skips_own(None, "", false));
    }

    #[test]
    fn our_mri_matches_whatever_its_case() {
        assert!(skips_own(Some("8:orgid:AB-cd"), "8:orgid:ab-CD", false));
    }

    #[test]
    fn the_default_selection_is_messages_only() {
        let default = [WatchEvent::Message];
        assert!(wants(&default, WatchEvent::Message));
        assert!(!wants(&default, WatchEvent::MessageUpdate));
        assert!(!wants(&default, WatchEvent::Typing));
    }

    #[test]
    fn all_selects_every_kind() {
        for kind in [
            WatchEvent::Message,
            WatchEvent::MessageUpdate,
            WatchEvent::Typing,
            WatchEvent::Read,
            WatchEvent::MessageLoss,
            WatchEvent::Presence,
        ] {
            assert!(wants(&[WatchEvent::All], kind), "{kind:?} not selected");
            assert!(wants(&[kind], kind), "{kind:?} not selected by name");
        }
    }

    fn ws_io_error() -> anyhow::Error {
        tokio_tungstenite::tungstenite::Error::Io(std::io::Error::other("no such host")).into()
    }

    #[test]
    fn a_clean_return_reconnects_at_once() {
        assert_eq!(
            next_backoff(32, PushEnd::Session(SessionEnd::Clean)),
            (0, 1)
        );
    }

    #[test]
    fn a_live_session_resets_the_backoff() {
        assert_eq!(next_backoff(32, PushEnd::Session(SessionEnd::Live)), (1, 2));
    }

    #[test]
    fn a_session_that_never_came_up_backs_off() {
        let steps: Vec<u64> = std::iter::successors(Some(BACKOFF_MIN), |b| {
            Some(next_backoff(*b, PushEnd::Session(SessionEnd::NeverLive)).1)
        })
        .take(8)
        .collect();
        assert_eq!(steps, vec![1, 2, 4, 8, 16, 32, 60, 60]);
    }

    #[test]
    fn a_transport_failure_waits_at_least_five_seconds() {
        assert_eq!(next_backoff(1, PushEnd::Transport), (5, 10));
        assert_eq!(next_backoff(32, PushEnd::Transport), (32, 60));
    }

    #[test]
    fn a_refused_connect_keeps_the_plain_backoff() {
        assert_eq!(next_backoff(4, PushEnd::Failed), (4, 8));
    }

    #[test]
    fn only_unreachable_counts_as_transport() {
        assert!(is_transport_error(&ws_io_error()));
        assert!(!is_transport_error(&anyhow::anyhow!(
            "registrar returned 401"
        )));
        assert!(!is_transport_error(
            &tokio_tungstenite::tungstenite::Error::ConnectionClosed.into()
        ));
    }

    #[test]
    fn a_transport_failure_is_found_under_context() {
        let err = ws_io_error().context("connecting to trouter");
        assert!(is_transport_error(&err));
    }
}
