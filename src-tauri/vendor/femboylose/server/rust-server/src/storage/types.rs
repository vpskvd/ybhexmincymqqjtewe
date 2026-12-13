use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct StateData {
    pub username: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type7_blob: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub type7_updated_at: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_loaded_config_id: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_loaded_style_id: Option<i32>,
    pub next_entry_id: i32,
    pub log: Vec<LogEntryData>,
    pub serial: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntryData {
    pub entry_id: i32,
    pub timestamp: i32,
    pub entry_type: String,
    pub author: String,
    pub name: String,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub deleted_at: Option<i32>,
}

pub struct UserData {
    pub username: String,
    pub type7_blob: Option<String>,
    pub type7_updated_at: Option<String>,
    pub last_loaded_config_id: Option<i32>,
    pub last_loaded_style_id: Option<i32>,
    pub serial: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScriptRow {
    pub entry_id: i32,
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct BrandingSettings {
    pub menu_title: String,
    pub about_title: String,
    pub watermark_logo: String,
    pub about_branch: String,
    pub about_updated: String,
    pub about_valid_until: String,
    pub profile_till_label: String,
    pub profile_till_value: String,
    pub hide_chat: bool,
    pub watermark_visible: bool,
    pub watermark_branding_visible: bool,
    pub watermark_branding_position: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
}

impl Default for BrandingSettings {
    fn default() -> Self {
        Self {
            menu_title: "FEMBOYLOSE".to_string(),
            about_title: "FEMBOYLOSE".to_string(),
            watermark_logo: "femboylose".to_string(),
            about_branch: "v2.0.0".to_string(),
            about_updated: "08.12.2026".to_string(),
            about_valid_until: "Lifetime".to_string(),
            profile_till_label: "Valid until".to_string(),
            profile_till_value: "Lifetime".to_string(),
            hide_chat: true,
            watermark_visible: true,
            watermark_branding_visible: true,
            watermark_branding_position: 0,
            username: None,
        }
    }
}
