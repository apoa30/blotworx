//! EM2 PC checkpoint producer. Lua wrapper 0xed1640, GameState admission
//! 0xed0ee0, first group member 0x967ed0, spawn transform copy 0x977070.
//! PC 0xed18e0/0xec8820 restore through the level loader, then 0x975021
//! or 0x975037 dispatches OnCheckpointLoaded. Disk slot encoding is separate.
use super::{
    assets::RuntimeEntity, em2_abilities, em2_global_state, em2_hud, em2_items,
    em2_music, em2_quest_path,
};
use mlua::{Lua, MultiValue, Value};
use std::sync::Arc;

#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(super) struct Request {
    pub callback: String,
    pub resolve_spawns: bool,
    pub markers: [String; 2],
}

impl Request {
    pub(super) fn from_lua(lua: &Lua, args: &MultiValue) -> mlua::Result<Self> {
        let resolve_spawns = match args.get(1) {
            Some(value) => em2_hud::pc_boolean(lua, value.clone())?,
            None => true,
        };
        Ok(Self {
            callback: argument_text(lua, args.front())?,
            resolve_spawns,
            markers: [argument_text(lua, args.get(2))?, argument_text(lua, args.get(3))?],
        })
    }
}

fn argument_text(lua: &Lua, value: Option<&Value>) -> mlua::Result<String> {
    lua.coerce_string(value.cloned().unwrap_or(Value::Nil))?
        .map(|text| {
            let bytes = text.as_bytes();
            let c_text = bytes.split(|&byte| byte == 0).next().unwrap_or_default();
            std::str::from_utf8(c_text).map(str::to_owned).map_err(mlua::Error::external)
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

pub(super) fn accepts_capture(game_state: u32) -> bool {
    matches!(game_state, 0xa017 | 3 | 1)
}

#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub(super) struct Spawn {
    pub source: u32,
    pub position: [f32; 3],
    pub rotation: [f32; 9],
}

impl Spawn {
    pub(super) fn from_entity(entity: &RuntimeEntity) -> Self {
        Self {
            source: entity.id,
            position: [entity.transform[12], entity.transform[13], entity.transform[14]],
            rotation: entity.runtime_rotation,
        }
    }

    pub(super) fn transform(self) -> crate::render_support::scene::Transform3D {
        use crate::render_support::scene::Transform3D;
        Transform3D {
            translation: self.position,
            rotation: std::array::from_fn(|row| std::array::from_fn(|col| self.rotation[row * 3 + col])),
            // 0x977096 overwrites the marker scale with the float at 0x12cdd4c.
            scale: [0.1; 3],
        }
    }
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct Snapshot {
    pub state: String,
    pub request: Request,
    pub spawns: [Option<Spawn>; 2],
    pub time: f32,
    pub globals: em2_global_state::State,
    pub items: em2_items::Checkpoint,
    pub abilities: em2_abilities::Checkpoint,
    pub music: em2_music::Cache,
    pub quest_path: em2_quest_path::State,
}

pub(crate) fn default_save_dir() -> std::path::PathBuf {
    #[cfg(windows)]
    let base = std::env::var_os("LOCALAPPDATA").map(std::path::PathBuf::from);
    #[cfg(all(not(windows), not(any(target_os = "horizon", target_os = "emscripten"))))]
    let base = dirs::data_local_dir();
    #[cfg(any(target_os = "horizon", target_os = "emscripten"))]
    let base: Option<std::path::PathBuf> = None;
    base.unwrap_or_else(std::env::temp_dir)
        .join("Blotworx Engine")
        .join("em2-saves")
}

pub(crate) fn slot_path(dir: &std::path::Path, slot: usize) -> std::path::PathBuf {
    dir.join(format!("slot_{slot}.json"))
}

pub(crate) fn slot_exists(dir: &std::path::Path, slot: usize) -> bool {
    slot_path(dir, slot).is_file()
}

pub(crate) fn write_slot(dir: &std::path::Path, slot: usize, snapshot: &Snapshot) -> anyhow::Result<()> {
    std::fs::create_dir_all(dir)?;
    let path = slot_path(dir, slot);
    let tmp = path.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(snapshot)?;
    std::fs::write(&tmp, bytes)?;
    std::fs::rename(&tmp, &path)?;
    Ok(())
}

pub(crate) fn read_slot(dir: &std::path::Path, slot: usize) -> anyhow::Result<Option<Snapshot>> {
    let path = slot_path(dir, slot);
    if !path.is_file() {
        return Ok(None);
    }
    let bytes = std::fs::read(&path)?;
    Ok(Some(serde_json::from_slice(&bytes)?))
}

impl Snapshot {
    pub(super) fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "state": self.state,
            "request": self.request,
            "spawns": self.spawns,
            "time": self.time,
            "globals": self.globals.summary(),
            "items": self.items,
            "abilities": self.abilities,
            "music": self.music.summary(),
            "quest_path": self.quest_path,
        })
    }
}

#[derive(Default)]
pub(super) struct State {
    pub spawns: [Option<Spawn>; 2],
    pub latest: Option<Arc<Snapshot>>,
    pub pending: Option<Request>,
    pub unresolved_marker: Option<String>,
    pub captures: u64,
    restores: u64,
    restore_requested: bool,
}

pub(super) struct Restore {
    pub snapshot: Arc<Snapshot>,
    captures: u64,
    restores: u64,
}

impl State {
    pub(super) fn request_restore(&mut self) -> bool {
        self.restore_requested = self.latest.is_some();
        self.restore_requested
    }

    pub(super) fn restore_requested(&self) -> bool {
        self.restore_requested
    }

    pub(super) fn take_restore(&mut self) -> Option<Restore> {
        if !std::mem::take(&mut self.restore_requested) {
            return None;
        }
        self.latest.as_ref().map(|snapshot| Restore {
            snapshot: Arc::clone(snapshot),
            captures: self.captures,
            restores: self.restores + 1,
        })
    }

    pub(super) fn restore(&mut self, request: &Restore) {
        self.spawns = request.snapshot.spawns;
        self.latest = Some(Arc::clone(&request.snapshot));
        self.captures = request.captures;
        self.restores = request.restores;
    }

    pub(super) fn summary(&self) -> serde_json::Value {
        serde_json::json!({
            "captures": self.captures,
            "pending": self.pending,
            "unresolved_marker": self.unresolved_marker,
            "latest": self.latest.as_deref().map(Snapshot::summary),
            "restores": self.restores,
            "restore_requested": self.restore_requested,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pc_wrapper_defaults_and_game_state_gate() -> anyhow::Result<()> {
        let lua = Lua::new();
        let empty = Request::from_lua(&lua, &MultiValue::new())?;
        assert!(empty.resolve_spawns);
        assert!(empty.callback.is_empty());
        let args: MultiValue = lua.load(
            "return 'reload', false, 'Mickey\\000ignored', 'Oswald', {}"
        ).eval()?;
        let request = Request::from_lua(&lua, &args)?;
        assert_eq!(request.callback, "reload");
        assert!(!request.resolve_spawns);
        assert_eq!(request.markers, ["Mickey", "Oswald"]);
        for mode in [0xa017, 3, 1] { assert!(accepts_capture(mode)); }
        for mode in [0xa015, 0, 2, 7] { assert!(!accepts_capture(mode)); }
        Ok(())
    }
}
