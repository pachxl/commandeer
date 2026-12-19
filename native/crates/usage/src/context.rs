//! Injected dependencies for the usage commands.

use std::{path::PathBuf, sync::Arc};

use crate::{
    env::UsageEnvironment,
    http::{HttpClient, ReqwestClient},
    poll::{Clock, RandomSource, SystemClock, SystemRandom},
    process::{ProcessLauncher, WindowsProcessLauncher},
};

pub const CLAUDE_USAGE_URL: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CODEX_USAGE_URL: &str = "https://chatgpt.com/backend-api/wham/usage";

#[derive(Debug, Clone)]
pub struct UsageEndpoints {
    pub claude_usage: String,
    pub codex_usage: String,
}

impl Default for UsageEndpoints {
    fn default() -> Self {
        Self {
            claude_usage: CLAUDE_USAGE_URL.to_owned(),
            codex_usage: CODEX_USAGE_URL.to_owned(),
        }
    }
}

#[derive(Clone)]
pub struct UsageContext {
    pub env: UsageEnvironment,
    pub cache_dir: PathBuf,
    pub clock: Arc<dyn Clock>,
    pub random: Arc<dyn RandomSource>,
    pub http: Arc<dyn HttpClient>,
    pub process: Arc<dyn ProcessLauncher>,
    pub endpoints: UsageEndpoints,
}

impl UsageContext {
    pub fn new(
        env: UsageEnvironment,
        cache_dir: PathBuf,
        clock: Arc<dyn Clock>,
        random: Arc<dyn RandomSource>,
        http: Arc<dyn HttpClient>,
        process: Arc<dyn ProcessLauncher>,
    ) -> Self {
        Self {
            env,
            cache_dir,
            clock,
            random,
            http,
            process,
            endpoints: UsageEndpoints::default(),
        }
    }

    pub fn system_defaults(cache_dir: PathBuf) -> Self {
        Self::new(
            UsageEnvironment::system(),
            cache_dir,
            Arc::new(SystemClock),
            Arc::new(SystemRandom::new()),
            Arc::new(ReqwestClient::new()),
            Arc::new(WindowsProcessLauncher),
        )
    }
}
