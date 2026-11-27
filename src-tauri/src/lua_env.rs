//! Keep a user's standalone Lua/LuaRocks installation out of the embedded game runtime.
use crate::error::LauncherError;
use std::{path::Path, process::Command};

const LUA_ENVIRONMENT: &[&str] = &[
    "LUA_PATH", "LUA_CPATH", "LUA_INIT",
    "LUA_PATH_5_1", "LUA_CPATH_5_1", "LUA_INIT_5_1",
];

pub fn configure(command: &mut Command, game_root: Option<&Path>) -> Result<(), LauncherError> {
    let lua_path = game_root.map(|root| {
        let root_text = root.to_string_lossy();
        if !root.is_absolute() || root_text.contains([';', '?', '\n', '\r']) {
            return Err(LauncherError::Validation("Game directory cannot be represented in the Lua search path".into()));
        }
        let root_text = root_text.replace('\\', "/");
        let root_text = root_text.trim_end_matches('/');
        // Absolute paths also work when a helper changes its current directory.
        // The trailing ;; asks Lua to append its own built-in defaults.
        Ok(format!("{root_text}/lua/?.lua;{root_text}/lua/?/init.lua;{root_text}/?.lua;{root_text}/?/init.lua;;"))
    }).transpose()?;
    for name in LUA_ENVIRONMENT { command.env_remove(name); }
    if let Some(lua_path) = lua_path { command.env("LUA_PATH", lua_path); }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    #[test]
    fn game_paths_replace_developer_overrides_without_changing_parent_environment() {
        let parent_path = std::env::var_os("LUA_PATH");
        let root = std::env::temp_dir().join("Game with spaces");
        let mut command = Command::new("not-executed");
        command.env("LUA_PATH", "unrelated-luajit/?.lua").env("LUA_CPATH", "unrelated-luajit/?.dll")
            .env("LUA_INIT", "unrelated-startup.lua").env("SteamAppId", "730");
        configure(&mut command, Some(&root)).unwrap();
        let values: HashMap<_, _> = command.get_envs().map(|(key, value)| (key.to_string_lossy().into_owned(), value.map(|value| value.to_string_lossy().into_owned()))).collect();
        let path = values["LUA_PATH"].as_ref().unwrap();
        let game = root.to_string_lossy().replace('\\', "/");
        assert!(path.starts_with(&format!("{game}/lua/?.lua;{game}/lua/?/init.lua;")));
        assert!(path.ends_with(";;") && !path.contains("unrelated-luajit"));
        for name in ["LUA_CPATH", "LUA_INIT", "LUA_PATH_5_1", "LUA_CPATH_5_1", "LUA_INIT_5_1"] { assert_eq!(values[name], None); }
        assert_eq!(values["SteamAppId"].as_deref(), Some("730"));
        assert_eq!(std::env::var_os("LUA_PATH"), parent_path);
    }

    #[test]
    fn attach_without_a_known_directory_uses_embedded_lua_defaults() {
        let mut command = Command::new("not-executed");
        configure(&mut command, None).unwrap();
        assert!(command.get_envs().filter(|(name, _)| LUA_ENVIRONMENT.contains(&name.to_str().unwrap())).all(|(_, value)| value.is_none()));
    }

    #[test]
    fn ambiguous_lua_search_paths_are_rejected() {
        for root in [std::path::PathBuf::from("relative-game"), std::env::temp_dir().join("game;other-directory")] {
            let mut command = Command::new("not-executed");
            assert!(configure(&mut command, Some(&root)).is_err());
        }
    }
}
