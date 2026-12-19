//! Global shortcut registration: palette, Game Mode, screenshot and
//! per-command bindings. Every change is transactional. The working binding
//! stays active until its replacement is registered and persisted.
//!
//! `RegisterHotKey` belongs to the thread that owns the manager's message
//! window, so [`Hotkeys`] must be created and used on the GPUI thread.

use std::{
    collections::{HashMap, HashSet},
    str::FromStr,
    sync::{Arc, RwLock},
};

use commandeer_services::{AppConfig, CommandOverride, ConfigService, StoreService};
use global_hotkey::{
    GlobalHotKeyManager,
    hotkey::{Code, HotKey, Modifiers},
};

pub const DEFAULT_HOTKEY: &str = "Ctrl+Space";
pub const DEFAULT_GAME_HOTKEY: &str = "Alt+Space";
/// PrintScreen registers but emits no key-down message, so it never fires.
pub const DEFAULT_SCREENSHOT_HOTKEY: &str = "Insert";

type Overrides = HashMap<String, CommandOverride>;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HotkeyTarget {
    Palette,
    Screenshot,
    Command(String),
}

/// Lookup shared with the hotkey event handler.
pub type HotkeyRoutes = Arc<RwLock<HashMap<u32, HotkeyTarget>>>;

trait Registry {
    fn register(&self, key: HotKey) -> Result<(), String>;
    fn unregister(&self, key: HotKey) -> Result<(), String>;
}

impl Registry for GlobalHotKeyManager {
    fn register(&self, key: HotKey) -> Result<(), String> {
        GlobalHotKeyManager::register(self, key).map_err(|error| error.to_string())
    }

    fn unregister(&self, key: HotKey) -> Result<(), String> {
        GlobalHotKeyManager::unregister(self, key).map_err(|error| error.to_string())
    }
}

/// Parse a binding such as `Ctrl+Space`. Names are case-insensitive.
pub fn parse(binding: &str) -> Result<HotKey, String> {
    let parts: Vec<&str> = binding
        .split('+')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .collect();
    let Some((key, modifiers)) = parts.split_last() else {
        return Err(format!("empty shortcut: {binding}"));
    };
    let code = parse_code(&key.to_lowercase())?;
    let mut flags = Modifiers::empty();
    for part in modifiers {
        flags |= match part.to_lowercase().as_str() {
            "ctrl" | "control" => Modifiers::CONTROL,
            "alt" => Modifiers::ALT,
            "shift" => Modifiers::SHIFT,
            "win" | "meta" | "cmd" | "super" => Modifiers::SUPER,
            _ => return Err(format!("unknown modifier '{part}' in {binding}")),
        };
    }
    Ok(HotKey::new(Some(flags), code))
}

fn parse_code(key: &str) -> Result<Code, String> {
    let unknown = || format!("unknown key '{key}'");
    Ok(match key {
        "space" => Code::Space,
        "printscreen" | "prtsc" | "print" => Code::PrintScreen,
        "enter" | "return" => Code::Enter,
        "escape" | "esc" => Code::Escape,
        "tab" => Code::Tab,
        "backspace" => Code::Backspace,
        "insert" | "ins" => Code::Insert,
        "delete" | "del" => Code::Delete,
        "home" => Code::Home,
        "end" => Code::End,
        "pageup" => Code::PageUp,
        "pagedown" => Code::PageDown,
        "up" => Code::ArrowUp,
        "down" => Code::ArrowDown,
        "left" => Code::ArrowLeft,
        "right" => Code::ArrowRight,
        "comma" => Code::Comma,
        "period" | "." => Code::Period,
        "slash" => Code::Slash,
        "semicolon" => Code::Semicolon,
        "quote" => Code::Quote,
        "backslash" => Code::Backslash,
        "bracketleft" | "[" => Code::BracketLeft,
        "bracketright" | "]" => Code::BracketRight,
        "minus" | "-" => Code::Minus,
        "equal" | "=" => Code::Equal,
        "grave" | "`" => Code::Backquote,
        _ => {
            let variant = match key.as_bytes() {
                [letter] if letter.is_ascii_alphabetic() => {
                    format!("Key{}", key.to_ascii_uppercase())
                }
                [digit] if digit.is_ascii_digit() => format!("Digit{key}"),
                [b'f', number @ ..]
                    if std::str::from_utf8(number)
                        .ok()
                        .filter(|text| !text.starts_with('0') && !text.starts_with('+'))
                        .and_then(|text| text.parse::<u8>().ok())
                        .is_some_and(|number| (1..=12).contains(&number)) =>
                {
                    key.to_ascii_uppercase()
                }
                _ => return Err(unknown()),
            };
            Code::from_str(&variant).map_err(|_| unknown())?
        }
    })
}

fn base_binding(config: &AppConfig, game_mode: bool) -> &str {
    if game_mode {
        config
            .global_hotkey_game
            .as_deref()
            .unwrap_or(DEFAULT_GAME_HOTKEY)
    } else {
        config.global_hotkey.as_deref().unwrap_or(DEFAULT_HOTKEY)
    }
}

fn screenshot_binding(config: &AppConfig) -> &str {
    config
        .screenshot_hotkey
        .as_deref()
        .unwrap_or(DEFAULT_SCREENSHOT_HOTKEY)
}

fn reserved(
    config: &AppConfig,
    commands: &HashMap<String, HotKey>,
) -> Result<HashSet<HotKey>, String> {
    let base = parse(base_binding(config, false))?;
    let game = parse(base_binding(config, true))?;
    let mut keys = HashSet::from([base, game]);
    let binding = screenshot_binding(config);
    if !binding.is_empty() {
        let screenshot = parse(binding)?;
        if !keys.insert(screenshot) {
            return Err(format!(
                "screenshot hotkey {binding} conflicts with a palette hotkey"
            ));
        }
    }
    for (id, key) in sorted(commands) {
        if keys.contains(&key) {
            return Err(format!(
                "command hotkey for {id} conflicts with a configured built-in hotkey"
            ));
        }
    }
    Ok(keys)
}

fn command_keys(overrides: &Overrides) -> Result<HashMap<String, HotKey>, String> {
    let mut rows: Vec<_> = overrides
        .iter()
        .filter_map(|(id, row)| Some((id, row.hotkey.as_deref()?)))
        .collect();
    rows.sort_unstable();
    let mut desired = HashMap::new();
    let mut owners = HashMap::new();
    for (id, binding) in rows {
        let key =
            parse(binding).map_err(|error| format!("invalid command hotkey for {id}: {error}"))?;
        if let Some(previous) = owners.insert(key, id) {
            return Err(format!(
                "command hotkey {binding} is assigned to both {previous} and {id}"
            ));
        }
        desired.insert(id.clone(), key);
    }
    Ok(desired)
}

fn sorted(keys: &HashMap<String, HotKey>) -> Vec<(&str, HotKey)> {
    let mut rows: Vec<_> = keys.iter().map(|(id, key)| (id.as_str(), *key)).collect();
    rows.sort_unstable_by_key(|(id, _)| *id);
    rows
}

fn replace_one(
    registry: &impl Registry,
    current: Option<HotKey>,
    desired: Option<HotKey>,
    label: &str,
) -> Result<(), String> {
    if current == desired {
        return Ok(());
    }
    if let Some(next) = desired {
        registry
            .register(next)
            .map_err(|error| format!("failed to register {label}: {error}"))?;
    }
    if let Some(previous) = current
        && let Err(error) = registry.unregister(previous)
    {
        let rollback = desired
            .and_then(|next| registry.unregister(next).err())
            .map(|error| format!("; rollback also failed: {error}"))
            .unwrap_or_default();
        return Err(format!(
            "failed to unregister the previous {label}: {error}{rollback}"
        ));
    }
    Ok(())
}

/// Command bindings can swap keys with each other, so the old set is released
/// first and restored in full when any part of the new set fails.
fn replace_commands(
    registry: &impl Registry,
    current: &HashMap<String, HotKey>,
    desired: &HashMap<String, HotKey>,
) -> Result<(), String> {
    if current == desired {
        return Ok(());
    }
    let mut removed = Vec::new();
    let mut added = Vec::new();
    let mut failure = None;
    for (id, key) in sorted(current) {
        if let Err(error) = registry.unregister(key) {
            failure = Some(format!(
                "failed to unregister command hotkey for {id}: {error}"
            ));
            break;
        }
        removed.push((id, key));
    }
    if failure.is_none() {
        for (id, key) in sorted(desired) {
            if let Err(error) = registry.register(key) {
                failure = Some(format!(
                    "failed to register command hotkey for {id}: {error}"
                ));
                break;
            }
            added.push((id, key));
        }
    }
    let Some(failure) = failure else {
        return Ok(());
    };
    let mut errors = Vec::new();
    for (id, key) in added {
        if let Err(error) = registry.unregister(key) {
            errors.push(format!("remove {id}: {error}"));
        }
    }
    for (id, key) in removed {
        if let Err(error) = registry.register(key) {
            errors.push(format!("restore {id}: {error}"));
        }
    }
    if errors.is_empty() {
        Err(failure)
    } else {
        Err(format!(
            "{failure}; rollback also failed for {}",
            errors.join(", ")
        ))
    }
}

#[derive(Default)]
struct Active {
    base: Option<HotKey>,
    screenshot: Option<HotKey>,
    commands: HashMap<String, HotKey>,
}

impl Active {
    fn set_base(
        &mut self,
        registry: &impl Registry,
        config: &AppConfig,
        game_mode: bool,
    ) -> Result<(), String> {
        let binding = base_binding(config, game_mode);
        let key = Some(parse(binding)?);
        replace_one(registry, self.base, key, &format!("base hotkey {binding}"))?;
        self.base = key;
        Ok(())
    }

    fn set_screenshot(
        &mut self,
        registry: &impl Registry,
        config: &AppConfig,
    ) -> Result<(), String> {
        let binding = screenshot_binding(config);
        let key = (!binding.is_empty()).then(|| parse(binding)).transpose()?;
        reserved(config, &self.commands)?;
        replace_one(
            registry,
            self.screenshot,
            key,
            &format!("screenshot hotkey {binding}"),
        )?;
        self.screenshot = key;
        Ok(())
    }

    fn set_commands(
        &mut self,
        registry: &impl Registry,
        config: &AppConfig,
        overrides: &Overrides,
    ) -> Result<(), String> {
        let desired = command_keys(overrides)?;
        reserved(config, &desired)?;
        for (id, key) in sorted(&desired) {
            if [self.base, self.screenshot].contains(&Some(key)) {
                return Err(format!(
                    "command hotkey for {id} conflicts with an active built-in hotkey"
                ));
            }
        }
        replace_commands(registry, &self.commands, &desired)?;
        self.commands = desired;
        Ok(())
    }

    fn routes(&self) -> HashMap<u32, HotkeyTarget> {
        self.commands
            .iter()
            .map(|(id, key)| (key.id(), HotkeyTarget::Command(id.clone())))
            .chain(self.base.map(|key| (key.id(), HotkeyTarget::Palette)))
            .chain(
                self.screenshot
                    .map(|key| (key.id(), HotkeyTarget::Screenshot)),
            )
            .collect()
    }
}

pub struct Hotkeys {
    manager: GlobalHotKeyManager,
    active: Active,
    routes: HotkeyRoutes,
    config: Arc<ConfigService>,
    store: Arc<StoreService>,
}

impl Hotkeys {
    pub fn new(
        routes: HotkeyRoutes,
        config: Arc<ConfigService>,
        store: Arc<StoreService>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            manager: GlobalHotKeyManager::new()?,
            active: Active::default(),
            routes,
            config,
            store,
        })
    }

    fn publish(&self) {
        *self
            .routes
            .write()
            .unwrap_or_else(|error| error.into_inner()) = self.active.routes();
    }

    /// Register everything for the current configuration. Only the palette
    /// binding is required. A screenshot or command binding owned by another
    /// application must not stop the launcher.
    pub fn reload(&mut self, game_mode: bool) -> Result<(), String> {
        let config = self.config.read_config()?;
        let result = self.active.set_base(&self.manager, &config, game_mode);
        if result.is_ok() {
            if let Err(error) = self.active.set_screenshot(&self.manager, &config) {
                eprintln!("Screenshot hotkey is unavailable: {error}");
            }
            let commands = self
                .store
                .read_overrides()
                .and_then(|overrides| self.active.set_commands(&self.manager, &config, &overrides));
            if let Err(error) = commands {
                eprintln!("Command hotkeys are unavailable: {error}");
            }
        }
        self.publish();
        result
    }

    pub fn set_global(
        &mut self,
        hotkey: &str,
        game_hotkey: Option<&str>,
        game_mode: bool,
    ) -> Result<(), String> {
        let hotkey = hotkey.trim();
        let game_hotkey = game_hotkey.map(str::trim);
        parse(hotkey)?;
        game_hotkey.map(parse).transpose()?;
        let previous = self.config.read_config()?;
        let mut next = previous.clone();
        next.global_hotkey = Some(hotkey.to_owned());
        if let Some(game) = game_hotkey {
            next.global_hotkey_game = Some(game.to_owned());
        }
        reserved(&next, &self.active.commands)?;
        self.active.set_base(&self.manager, &next, game_mode)?;
        let saved = self.config.update_config(|config| {
            config.global_hotkey = next.global_hotkey.clone();
            config.global_hotkey_game = next.global_hotkey_game.clone();
        });
        let result = saved.map(drop).map_err(|error| {
            let rollback = self
                .active
                .set_base(&self.manager, &previous, game_mode)
                .err()
                .map(|error| format!("; active-hotkey rollback also failed: {error}"))
                .unwrap_or_default();
            format!("failed to persist the hotkey: {error}{rollback}")
        });
        self.publish();
        result
    }

    pub fn set_screenshot(&mut self, hotkey: &str) -> Result<(), String> {
        let hotkey = hotkey.trim();
        parse(hotkey)?;
        let previous = self.config.read_config()?;
        let mut next = previous.clone();
        next.screenshot_hotkey = Some(hotkey.to_owned());
        self.active.set_screenshot(&self.manager, &next)?;
        let saved = self
            .config
            .update_config(|config| config.screenshot_hotkey = next.screenshot_hotkey.clone());
        let result = saved.map(drop).map_err(|error| {
            let rollback = self
                .active
                .set_screenshot(&self.manager, &previous)
                .err()
                .map(|error| format!("; active-hotkey rollback also failed: {error}"))
                .unwrap_or_default();
            format!("failed to persist the hotkey: {error}{rollback}")
        });
        self.publish();
        result
    }

    pub fn set_command(&mut self, id: &str, hotkey: Option<&str>) -> Result<(), String> {
        let hotkey = hotkey.map(str::trim).filter(|binding| !binding.is_empty());
        hotkey.map(parse).transpose()?;
        let config = self.config.read_config()?;
        let previous = self.store.read_overrides()?;
        let mut next = previous.clone();
        let mut row = next.remove(id).unwrap_or_default();
        row.hotkey = hotkey.map(str::to_owned);
        if row != CommandOverride::default() {
            next.insert(id.to_owned(), row);
        }
        self.active.set_commands(&self.manager, &config, &next)?;
        let result = self.store.write_overrides(&next).map_err(|error| {
            let rollback = self
                .active
                .set_commands(&self.manager, &config, &previous)
                .err()
                .map(|error| format!("; command-hotkey rollback also failed: {error}"))
                .unwrap_or_default();
            format!("failed to persist command hotkeys: {error}{rollback}")
        });
        self.publish();
        result
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[derive(Default)]
    struct Fake {
        live: RefCell<HashSet<HotKey>>,
        fail_register: HashSet<HotKey>,
        fail_unregister: HashSet<HotKey>,
    }

    impl Registry for Fake {
        fn register(&self, key: HotKey) -> Result<(), String> {
            if self.fail_register.contains(&key) || !self.live.borrow_mut().insert(key) {
                return Err("unavailable".into());
            }
            Ok(())
        }

        fn unregister(&self, key: HotKey) -> Result<(), String> {
            if self.fail_unregister.contains(&key) || !self.live.borrow_mut().remove(&key) {
                return Err("not registered".into());
            }
            Ok(())
        }
    }

    fn fake(keys: &[&str]) -> Fake {
        Fake {
            live: RefCell::new(keys.iter().map(|key| parse(key).unwrap()).collect()),
            ..Fake::default()
        }
    }

    fn keys(rows: &[(&str, &str)]) -> HashMap<String, HotKey> {
        rows.iter()
            .map(|(id, key)| ((*id).to_owned(), parse(key).unwrap()))
            .collect()
    }

    fn row(hotkey: &str) -> CommandOverride {
        CommandOverride {
            hotkey: Some(hotkey.into()),
            ..CommandOverride::default()
        }
    }

    #[test]
    fn bindings_parse_like_the_reference() {
        assert_eq!(
            parse(" ctrl + SPACE ").unwrap(),
            HotKey::new(Some(Modifiers::CONTROL), Code::Space)
        );
        assert_eq!(
            parse("Win+Shift+T").unwrap(),
            HotKey::new(Some(Modifiers::SUPER | Modifiers::SHIFT), Code::KeyT)
        );
        assert_eq!(parse("F12").unwrap(), HotKey::new(None, Code::F12));
        assert_eq!(
            parse("Alt+7").unwrap(),
            HotKey::new(Some(Modifiers::ALT), Code::Digit7)
        );
        for invalid in ["", "+", "Hyper+A", "Ctrl+Nope", "F13", "F0", "F01"] {
            assert!(parse(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn a_failed_replacement_keeps_the_working_binding() {
        let mut registry = fake(&["Ctrl+Space"]);
        let (old, next) = (parse("Ctrl+Space").unwrap(), parse("Alt+P").unwrap());
        registry.fail_register.insert(next);
        assert!(replace_one(&registry, Some(old), Some(next), "base").is_err());
        assert_eq!(*registry.live.borrow(), HashSet::from([old]));

        let mut registry = fake(&["Ctrl+Space"]);
        registry.fail_unregister.insert(old);
        assert!(replace_one(&registry, Some(old), Some(next), "base").is_err());
        assert_eq!(*registry.live.borrow(), HashSet::from([old]));
    }

    #[test]
    fn commands_swap_and_roll_back_as_a_set() {
        let before = keys(&[("a", "Ctrl+1"), ("b", "Ctrl+2")]);
        let swapped = keys(&[("a", "Ctrl+2"), ("b", "Ctrl+1")]);
        let registry = fake(&["Ctrl+1", "Ctrl+2"]);
        replace_commands(&registry, &before, &swapped).unwrap();

        let mut registry = fake(&["Ctrl+1", "Ctrl+2"]);
        registry.fail_register.insert(parse("Ctrl+9").unwrap());
        let next = keys(&[("a", "Ctrl+8"), ("b", "Ctrl+9")]);
        assert!(replace_commands(&registry, &before, &next).is_err());
        assert_eq!(
            *registry.live.borrow(),
            before.values().copied().collect::<HashSet<_>>()
        );
    }

    #[test]
    fn conflicting_bindings_never_reach_the_registry() {
        let registry = fake(&[]);
        let config = AppConfig::default();
        let mut active = Active::default();
        active.set_base(&registry, &config, false).unwrap();
        active.set_screenshot(&registry, &config).unwrap();
        for binding in ["Ctrl+Space", "Alt+Space", "Insert"] {
            let overrides = Overrides::from([("a".into(), row(binding))]);
            assert!(active.set_commands(&registry, &config, &overrides).is_err());
        }
        let duplicate = Overrides::from([("a".into(), row("Ctrl+1")), ("b".into(), row("ctrl+1"))]);
        assert!(
            active
                .set_commands(&registry, &config, &duplicate)
                .unwrap_err()
                .contains("assigned to both a and b")
        );
        assert_eq!(registry.live.borrow().len(), 2);

        let clash = AppConfig {
            screenshot_hotkey: Some("Alt+Space".into()),
            ..AppConfig::default()
        };
        assert!(active.set_screenshot(&registry, &clash).is_err());
    }

    #[test]
    fn game_mode_swaps_the_base_binding_and_routes_follow() {
        let registry = fake(&[]);
        let config = AppConfig::default();
        let mut active = Active::default();
        active.set_base(&registry, &config, false).unwrap();
        active
            .set_commands(
                &registry,
                &config,
                &Overrides::from([("system:lock".into(), row("Ctrl+Alt+L"))]),
            )
            .unwrap();
        active.set_base(&registry, &config, true).unwrap();
        let game = parse(DEFAULT_GAME_HOTKEY).unwrap();
        assert!(registry.live.borrow().contains(&game));
        assert!(
            !registry
                .live
                .borrow()
                .contains(&parse(DEFAULT_HOTKEY).unwrap())
        );
        let routes = active.routes();
        assert_eq!(routes[&game.id()], HotkeyTarget::Palette);
        assert_eq!(
            routes[&parse("Ctrl+Alt+L").unwrap().id()],
            HotkeyTarget::Command("system:lock".into())
        );
    }
}
