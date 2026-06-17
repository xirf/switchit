// ── Chat feature — pure data types ───────────────────────────────────────────

/// Which side of a conversation a message belongs to.
#[derive(Debug, Clone)]
pub enum SenderRole {
    User,
    /// The model alias that produced this reply.
    Assistant { model: String },
    /// Informational messages produced by the TUI itself (errors, /help, etc.)
    System,
}

/// A single turn in the conversation.
#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: SenderRole,
    pub content: String,
}

/// Whether the TUI rotates through all aliases on failure.
#[derive(Debug, Clone, PartialEq)]
pub enum ChatMode {
    Normal,
    TryAll,
}

impl ChatMode {
    pub fn toggle(&mut self) {
        *self = match self {
            ChatMode::Normal => ChatMode::TryAll,
            ChatMode::TryAll => ChatMode::Normal,
        };
    }

    pub fn label(&self) -> &'static str {
        match self {
            ChatMode::Normal => "OFF",
            ChatMode::TryAll => "ON",
        }
    }
}

/// Current activity state of the chat subsystem.
#[derive(Debug, Clone)]
pub enum ChatStatus {
    Idle,
    /// Actively waiting for a response; `attempt` counts how many models have been tried.
    Sending { model: String, attempt: usize },
    Error(String),
}

impl ChatStatus {
    #[allow(dead_code)]
    pub fn label(&self) -> String {
        match self {
            ChatStatus::Idle => "IDLE".to_string(),
            ChatStatus::Sending { model, attempt } => {
                format!("SENDING [{}] (attempt {})", model, attempt + 1)
            }
            ChatStatus::Error(e) => format!("ERR: {}", e),
        }
    }
}

/// Events produced by the background chat request task.
#[derive(Debug, Clone)]
pub enum ChatEvent {
    TryingModel { model: String, attempt: usize, index: usize },
    Chunk { content: String },
    Success { model: String, response: String },
    Failure { error: String },
}

/// All mutable state owned by the chat tab.
pub struct ChatState {
    /// Full conversation history for the current session.
    pub messages: Vec<ChatMessage>,
    /// Raw text currently sitting in the slash-command input bar.
    pub input: String,
    pub mode: ChatMode,
    /// Alias names loaded from `/v1/models` at startup (aliases only).
    pub models: Vec<String>,
    /// Index into `models` for the currently selected model.
    pub selected: usize,
    /// Index into `models` for the model that is actively being tried
    /// (may differ from `selected` during a TryAll rotate cycle).
    pub trying: usize,
    pub status: ChatStatus,
    /// Vertical scroll offset for the chat history panel.
    pub scroll: u16,
}

impl ChatState {
    pub fn new(models: Vec<String>) -> Self {
        Self {
            messages: Vec::new(),
            input: "/".to_string(),
            mode: ChatMode::Normal,
            selected: 0,
            trying: 0,
            status: ChatStatus::Idle,
            scroll: 0,
            models,
        }
    }

    /// The alias name of the currently selected model, or a fallback string.
    pub fn selected_model(&self) -> &str {
        self.models
            .get(self.selected)
            .map(|s| s.as_str())
            .unwrap_or("(no models)")
    }

    /// The alias name of the model currently being attempted.
    #[allow(dead_code)]
    pub fn trying_model(&self) -> &str {
        self.models
            .get(self.trying)
            .map(|s| s.as_str())
            .unwrap_or("(no models)")
    }

    /// Push a user-visible message without adding it to the LLM history.
    pub fn push_system(&mut self, text: impl Into<String>) {
        self.messages.push(ChatMessage {
            role: SenderRole::System,
            content: text.into(),
        });
    }
}
