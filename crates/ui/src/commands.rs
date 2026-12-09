//! The registry of commands: every action a user can run, with its name in the interface, where
//! it applies and its default shortcuts.
//!
//! Each feature registers its commands in its `init` with [`register`]. The registry is what the
//! command palette lists and what the keymap binds: an action that isn't registered has no
//! shortcut and can't be found, so every action in the app is registered.

use gpui_kit::{Action, App, Global, SharedString};

/// One command: an action, its translated name, the key context it applies in and its default
/// shortcuts.
pub struct CommandSpec {
    action: Box<dyn Action>,
    label: fn(&App) -> SharedString,
    context: Option<&'static str>,
    default_keys: &'static [&'static str],
}

impl CommandSpec {
    /// A command that runs `action`, shown as `label`. It applies everywhere and has no default
    /// shortcut until [`Self::context`] and [`Self::default_keys`] say otherwise.
    ///
    /// `label` reads the name from the message catalog, such as
    /// `|cx| t!(cx, "command-quit")`.
    pub fn new(action: impl Action, label: fn(&App) -> SharedString) -> Self {
        Self {
            action: Box::new(action),
            label,
            context: None,
            default_keys: &[],
        }
    }

    /// The key context the command's shortcuts apply in, such as
    /// [`crate::workspace::KEY_CONTEXT`]. Without one, they apply wherever focus is.
    pub fn context(mut self, context: &'static str) -> Self {
        self.context = Some(context);
        self
    }

    /// The default shortcuts, in gpui's keystroke syntax. `secondary-` is Command on macOS and
    /// Control elsewhere; keystrokes separated by a space form a sequence (`ctrl-k ctrl-s`).
    pub fn default_keys(mut self, keys: &'static [&'static str]) -> Self {
        self.default_keys = keys;
        self
    }

    /// The action's name, such as `workspace::ToggleSidebar`. This is how the keymap file names
    /// the command.
    pub fn name(&self) -> &'static str {
        self.action.name()
    }

    /// The action the command runs.
    pub fn action(&self) -> &dyn Action {
        self.action.as_ref()
    }

    /// The command's name in the interface, in the user's language.
    pub fn label(&self, cx: &App) -> SharedString {
        (self.label)(cx)
    }

    /// The key context the shortcuts apply in, or `None` for everywhere.
    pub fn key_context(&self) -> Option<&'static str> {
        self.context
    }

    /// The default shortcuts.
    pub fn defaults(&self) -> &'static [&'static str] {
        self.default_keys
    }
}

/// Every registered command, in registration order.
#[derive(Default)]
pub struct CommandRegistry {
    commands: Vec<CommandSpec>,
}

impl Global for CommandRegistry {}

impl CommandRegistry {
    /// The registered commands, in registration order.
    pub fn commands(&self) -> &[CommandSpec] {
        &self.commands
    }

    /// The command that runs the action named `name`.
    pub fn get(&self, name: &str) -> Option<&CommandSpec> {
        self.commands.iter().find(|command| command.name() == name)
    }

    /// Whether the action named `name` is registered.
    pub fn contains(&self, name: &str) -> bool {
        self.get(name).is_some()
    }
}

/// Adds `commands` to the registry. A command whose action is already registered replaces the
/// earlier one. If the keymap is already in effect, it is applied again so the new commands get
/// their shortcuts.
pub fn register(cx: &mut App, commands: impl IntoIterator<Item = CommandSpec>) {
    let registry = cx.default_global::<CommandRegistry>();
    for command in commands {
        match registry
            .commands
            .iter()
            .position(|existing| existing.name() == command.name())
        {
            Some(index) => registry.commands[index] = command,
            None => registry.commands.push(command),
        }
    }
    crate::keymap::refresh(cx);
}

/// The registered commands, in registration order; empty when nothing is registered yet.
pub fn commands(cx: &App) -> &[CommandSpec] {
    cx.try_global::<CommandRegistry>()
        .map_or(&[], CommandRegistry::commands)
}

/// The registered command that runs the action named `name`.
pub fn find<'a>(cx: &'a App, name: &str) -> Option<&'a CommandSpec> {
    commands(cx).iter().find(|command| command.name() == name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui_kit::{TestAppContext, actions};

    actions!(commands_test, [First, Second]);

    fn first_label(_: &App) -> SharedString {
        "first".into()
    }

    fn other_label(_: &App) -> SharedString {
        "other".into()
    }

    #[gpui_kit::test]
    fn registers_commands_in_order_and_replaces_duplicates(cx: &mut TestAppContext) {
        cx.update(|cx| {
            assert!(commands(cx).is_empty());
            assert!(find(cx, "commands_test::First").is_none());
            register(
                cx,
                [
                    CommandSpec::new(First, first_label)
                        .context("Ctx")
                        .default_keys(&["ctrl-f"]),
                    CommandSpec::new(Second, first_label),
                ],
            );
            register(cx, [CommandSpec::new(First, other_label)]);

            let registry = cx.global::<CommandRegistry>();
            let names: Vec<_> = registry.commands().iter().map(CommandSpec::name).collect();
            assert_eq!(names, ["commands_test::First", "commands_test::Second"]);
            let first = registry.get("commands_test::First").unwrap();
            assert_eq!(first.label(cx).as_ref(), "other");
            assert_eq!(first.key_context(), None);
            assert_eq!(first.defaults(), &[] as &[&str]);
            assert!(first.action().partial_eq(&First));
            assert!(registry.contains("commands_test::Second"));
            assert_eq!(commands(cx).len(), 2);
            assert!(find(cx, "commands_test::Second").is_some());
            assert!(!registry.contains("commands_test::Third"));
        });
    }
}
