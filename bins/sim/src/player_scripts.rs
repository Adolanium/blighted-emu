// SPDX-License-Identifier: AGPL-3.0-or-later
//! The Slayer script of the sim's players ([`nw_sim_core::slayer_script`]): one template that the
//! client's own compiled script builds, and from which each player gets its own runner.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};

use nw_content::gameplay_config::KeyStack;
use nw_content::layout::ContentLayout;
use nw_content::player_script::{PlayerScript, PlayerScriptError};
use nw_sim_core::slayer_script::MachineError;
use nw_sim_core::slayer_script::components::ComponentTables;
use nw_sim_core::slayer_script::runner::RunnerTemplate;
use nw_sim_core::slayer_script::runner::calls::{self, CallsError};

/// The script cannot be made.
#[derive(Debug, thiserror::Error)]
pub enum PlayerScriptsError {
    /// The script table cannot be read.
    #[error(transparent)]
    Table(#[from] PlayerScriptError),
    /// The client's code stopped while it built the template.
    #[error("player script template: {0}")]
    Template(MachineError),
    /// The script makes a call of the server it does not answer, so a player would stand still.
    #[error(transparent)]
    Calls(#[from] CallsError),
}

/// What the template is made of.
#[derive(Debug, Clone)]
pub struct ScriptSource {
    /// The content folder with the script table.
    pub layout: ContentLayout,
    /// The client's input actions, by number.
    pub inputs: Vec<String>,
    /// The remote config the server gives the client.
    pub stack_config: KeyStack,
    /// The rows the script's components look up.
    pub tables: Arc<ComponentTables>,
}

impl ScriptSource {
    /// The template. The script table stays in memory for the life of the process: every
    /// player's runner reads it. Its maker listed the calls the script makes of the server; the
    /// server answers all of them, or there is no template.
    fn template(self) -> Result<RunnerTemplate, PlayerScriptsError> {
        let script = Box::leak(Box::new(PlayerScript::load(&self.layout)?));
        let template = RunnerTemplate::new(script, self.inputs, self.stack_config, self.tables)
            .map_err(PlayerScriptsError::Template)?;
        calls::check(&template, &script.host_calls)?;
        Ok(template)
    }
}

type Built = Result<RunnerTemplate, PlayerScriptsError>;

/// The script template of every player, built the first time it is asked for. The sim asks for
/// it at its start ([`crate::run::run`]).
pub struct PlayerScripts {
    tables: Arc<ComponentTables>,
    template: LazyLock<Built, Box<dyn FnOnce() -> Built + Send>>,
    built: Arc<AtomicBool>,
}

impl PlayerScripts {
    /// The script made of `source`.
    #[must_use]
    pub fn new(source: ScriptSource) -> Self {
        let built = Arc::new(AtomicBool::new(false));
        let done = Arc::clone(&built);
        Self {
            tables: Arc::clone(&source.tables),
            template: LazyLock::new(Box::new(move || {
                let template = source.template();
                done.store(template.is_ok(), Ordering::Release);
                template
            })),
            built,
        }
    }

    /// Whether the template is there already.
    #[must_use]
    pub fn is_built(&self) -> bool {
        self.built.load(Ordering::Acquire)
    }

    /// The rows the script's components look up.
    #[must_use]
    pub fn tables(&self) -> &ComponentTables {
        &self.tables
    }

    /// The template.
    ///
    /// # Errors
    ///
    /// Returns the [`PlayerScriptsError`] that stopped its build.
    pub fn template(&self) -> Result<&RunnerTemplate, &PlayerScriptsError> {
        self.template.as_ref()
    }
}

impl fmt::Debug for PlayerScripts {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("PlayerScripts")
            .finish_non_exhaustive()
    }
}

#[cfg(all(test, feature = "local-data"))]
mod local_data_tests {
    use super::*;
    use crate::combat::test_support::test_scripts;

    /// The installed script gives one template, which every caller shares.
    #[test]
    fn the_installed_script_gives_one_template() {
        let scripts = test_scripts();
        let template = scripts.template().expect("the template");
        let again = test_scripts();
        assert!(std::ptr::eq(
            template,
            again.template().expect("the template")
        ));
    }

    /// A content folder with no script table gives the error of the read, not a template.
    #[test]
    fn a_missing_table_gives_its_error() {
        const NO_FOLDER: &str = "no-such-content-folder";
        let scripts = PlayerScripts::new(ScriptSource {
            layout: ContentLayout::new(NO_FOLDER, "0"),
            inputs: Vec::new(),
            stack_config: KeyStack::default(),
            tables: Arc::default(),
        });
        assert!(matches!(
            scripts.template(),
            Err(PlayerScriptsError::Table(_))
        ));
    }
}
