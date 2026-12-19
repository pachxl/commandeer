//! Immutable root-command catalog snapshot shared by the engine and view model.

use std::collections::HashMap;
use std::sync::Arc;

use commandeer_core::palette::{Command, CommandId};
use commandeer_providers::ProviderCommand;

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub revision: u64,
    pub commands: Vec<ProviderCommand>,
    pub core_commands: Vec<Command>,
    by_id: HashMap<String, usize>,
}

impl Catalog {
    pub fn build(commands: Vec<ProviderCommand>, revision: u64) -> Self {
        let core_commands: Vec<Command> = commands
            .iter()
            .map(ProviderCommand::to_core_command)
            .collect();
        let by_id = commands
            .iter()
            .enumerate()
            .map(|(index, command)| (command.id.clone(), index))
            .collect();
        Self {
            revision,
            commands,
            core_commands,
            by_id,
        }
    }

    pub fn empty(revision: u64) -> Self {
        Self {
            revision,
            ..Self::default()
        }
    }

    pub fn find(&self, id: &str) -> Option<&ProviderCommand> {
        self.by_id
            .get(id)
            .and_then(|index| self.commands.get(*index))
    }

    pub fn find_index(&self, id: &str) -> Option<usize> {
        self.by_id.get(id).copied()
    }

    pub fn command_id(&self, id: &str) -> Option<CommandId> {
        self.find(id)
            .map(|command| CommandId::new(command.id.clone()))
    }

    pub fn provider_commands(&self) -> &[ProviderCommand] {
        &self.commands
    }

    pub fn core_commands(&self) -> &[Command] {
        &self.core_commands
    }
}

pub type SharedCatalog = Arc<Catalog>;
