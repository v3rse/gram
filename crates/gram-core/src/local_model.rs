//! The local model shared by Rewrite and optional Local LLM Corrections.

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum LocalModelTier {
    #[default]
    Fast,
    Balanced,
    Accurate,
}

impl LocalModelTier {
    pub const ALL: [Self; 3] = [Self::Fast, Self::Balanced, Self::Accurate];

    pub fn id(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::Accurate => "accurate",
        }
    }

    pub fn parse(id: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|tier| tier.id() == id)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Fast => "Fast",
            Self::Balanced => "Balanced",
            Self::Accurate => "Accurate",
        }
    }

    pub fn model_name(self) -> &'static str {
        match self {
            Self::Fast => "Qwen3.5-0.8B",
            Self::Balanced => "Qwen3.5-2B",
            Self::Accurate => "Qwen3.5-4B",
        }
    }

    /// Approximate model size, excluding the shared runtime.
    pub fn size_label(self) -> &'static str {
        match self {
            Self::Fast => "~530 MB",
            Self::Balanced => "~1.3 GB",
            Self::Accurate => "~2.7 GB",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Fast => "Quickest replies and lowest memory use.",
            Self::Balanced => "Trades some speed for accuracy.",
            Self::Accurate => "Favors accuracy. Uses the most memory and time.",
        }
    }
}
