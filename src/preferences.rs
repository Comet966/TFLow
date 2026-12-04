use anyhow::{Result, ensure};
use rusqlite::OptionalExtension;
use serde::{Deserialize, Serialize};

use crate::UsageStore;

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DashboardFont {
    #[default]
    System,
    Pingfang,
    Songti,
    Inter,
    Helvetica,
    Georgia,
    ComicSans,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisiblePlatforms {
    #[default]
    All,
    Codex,
    Antigravity,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MenuBarMode {
    #[default]
    Both,
    Fastest,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppearancePreferences {
    pub theme: ThemeMode,
    pub chart_palette: String,
    pub font: DashboardFont,
    pub visible_platforms: VisiblePlatforms,
    pub menu_bar: MenuBarMode,
}

impl Default for AppearancePreferences {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            chart_palette: "default".into(),
            font: DashboardFont::System,
            visible_platforms: VisiblePlatforms::All,
            menu_bar: MenuBarMode::Both,
        }
    }
}

impl AppearancePreferences {
    pub fn validate(&self) -> Result<()> {
        let palette = &self.chart_palette;
        ensure!(
            !palette.is_empty()
                && palette.len() <= 64
                && palette
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
            "invalid chart palette identifier"
        );
        Ok(())
    }
}

impl UsageStore {
    pub fn appearance(&self) -> Result<AppearancePreferences> {
        let value: Option<String> = self
            .connection
            .query_row(
                "SELECT value FROM appearance_preferences WHERE id = 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(value
            .as_deref()
            .map(serde_json::from_str)
            .transpose()?
            .unwrap_or_default())
    }

    pub fn save_appearance(&self, preferences: &AppearancePreferences) -> Result<()> {
        preferences.validate()?;
        self.connection.execute(
            "INSERT INTO appearance_preferences(id, value) VALUES (1, ?)
             ON CONFLICT(id) DO UPDATE SET value = excluded.value",
            [serde_json::to_string(preferences)?],
        )?;
        Ok(())
    }
}
