use std::path::PathBuf;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    pub data_dir: PathBuf,
    pub device_id: String,
    pub device_name: String,
    pub platform: String,
    pub app_version: String,
}

impl ClientConfig {
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            device_id: format!("ios-{}", &crate::new_id()[..8]),
            device_name: "iPhone".into(),
            platform: "ios".into(),
            app_version: env!("CARGO_PKG_VERSION").into(),
        }
    }

    pub fn peer(data_dir: impl Into<PathBuf>) -> Self {
        Self::new(data_dir)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Credentials {
    /// Direct peer-to-peer mode (LAN / Tailscale / direct IP) with zero central account.
    Peer,
    Demo(DemoOptions),
}

impl Credentials {
    pub fn is_demo(&self) -> bool {
        matches!(self, Credentials::Demo(_))
    }

    pub fn is_peer(&self) -> bool {
        matches!(self, Credentials::Peer)
    }

    pub fn org_id(&self) -> &str {
        match self {
            Credentials::Peer => "local",
            Credentials::Demo(_) => "demo",
        }
    }

    pub fn user_id(&self) -> &str {
        match self {
            Credentials::Peer => "local",
            Credentials::Demo(_) => "demo",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DemoOptions {
    pub fixture: DemoFixture,
    pub transcript_scale: TranscriptScale,
    pub stream_speed: StreamSpeed,
    pub long_reply: bool,
}

impl Default for DemoOptions {
    fn default() -> Self {
        Self {
            fixture: DemoFixture::Standard,
            transcript_scale: TranscriptScale::Normal,
            stream_speed: StreamSpeed::Realistic,
            long_reply: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DemoFixture {
    Standard,
    NoProjects,
    IosOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TranscriptScale {
    Normal,
    Big,
    Huge,
    Turns(u32),
}

impl TranscriptScale {
    pub fn turns(self) -> Option<u32> {
        match self {
            TranscriptScale::Normal => None,
            TranscriptScale::Big => Some(120),
            TranscriptScale::Huge => Some(600),
            TranscriptScale::Turns(n) => Some(n),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamSpeed {
    Realistic,
    Fast,
}
