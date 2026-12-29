use super::*;
use crate::desktop_sync::Command;
use crate::agents::ConnectorTemplate;

impl Controller {
    pub fn create_connector(
        &mut self,
        template: ConnectorTemplate,
        name: String,
    ) -> Result<AgentId, String> {
        if self.is_remote() {
            return self.fwd(Command::CreateConnector { template: template.key().into(), name });
        }
        let name = name.trim();
        if name.is_empty() {
            return Err("Enter a connector name.".into());
        }
        let agent = loop {
            let id = getrandom::u64().map_err(|error| error.to_string())?;
            let agent = AgentId::Connector { template, id };
            if self.agents.get(agent).is_none()
                && !self.threads().iter().any(|thread| {
                    thread.agent == agent
                        || thread.segments.iter().any(|segment| segment.agent == agent)
                })
                && !self.managed_jobs.contains_key(&agent)
            {
                break agent;
            }
        };
        // A managed adapter can live outside PATH. Reuse its executable and
        // bootstrap arguments, without copying another connector's environment.
        let managed = template
            .builtin()
            .and_then(|builtin| self.managed.get(builtin.template_key()));
        self.upsert_agent_setting(AgentSetting {
            id: agent.as_str().into_owned(),
            name: name.to_owned(),
            command: managed.map_or_else(
                || agent.adapter().to_owned(),
                |install| install.command.clone(),
            ),
            args: managed.map_or_else(
                || agent.default_args().to_owned(),
                |install| install.args.clone(),
            ),
            env: managed.map_or_else(String::new, |install| install.env.clone()),
            enabled: true,
            ..Default::default()
        });
        Ok(agent)
    }

    pub fn agent_setting(&self, agent: AgentId) -> Option<AgentSetting> {
        self.agents.get(agent).cloned().or_else(|| {
            (!self.agents.is_missing(agent)).then(|| AgentSetting {
                id: agent.as_str().into_owned(),
                command: agent.adapter().to_owned(),
                args: agent.default_args().to_owned(),
                enabled: agents::resolve(agent.cli()).is_some(),
                ..Default::default()
            })
        })
    }

    pub(crate) fn tracks_connector_sign_in(&self) -> bool {
        !self.is_remote()
            || self.remote_hello().is_some_and(|hello| {
                hello.protocol >= crate::desktop_sync::CONNECTOR_SIGN_IN_PROTOCOL
            })
    }

    pub fn connector_sign_in_required(&self, agent: AgentId) -> bool {
        if let Some(global) = self.remote_global() {
            return global.connectors_needing_sign_in.contains(&agent);
        }
        self.connectors_needing_sign_in.contains(&agent)
    }

    pub fn set_connector_sign_in_required(&mut self, agent: AgentId, required: bool) {
        if self.is_remote() {
            if self.tracks_connector_sign_in() {
                self.fwd_unit(Command::SetConnectorSignInRequired { agent, required });
            }
            return;
        }
        let changed = if required && !self.agents.is_missing(agent) {
            self.connectors_needing_sign_in.insert(agent)
        } else {
            let removed = self.connectors_needing_sign_in.remove(&agent);
            if removed {
                // Signed in, also outside Akerflux: its models may differ.
                self.models.invalidate(agent);
            }
            let before = self.connection_notices.len();
            self.connection_notices.retain(|_, notice| !notice.needs_sign_in(agent));
            removed || self.connection_notices.len() != before
        };
        if changed {
            self.touch();
        }
    }

    pub fn upsert_agent_setting(&mut self, setting: AgentSetting) {
        if self.is_remote() {
            return self.fwd_unit(Command::UpsertAgentSetting { setting });
        }
        if setting.id.trim().is_empty()
            || AgentId::parse(&setting.id)
                .is_some_and(|id| self.agents.removed_builtins.contains(&id))
        {
            return;
        }
        let agent = AgentId::parse(&setting.id);
        let launch_changed = agent.and_then(|id| self.agent_setting(id)).is_some_and(|previous| {
            previous.command != setting.command || previous.args != setting.args || previous.env != setting.env
        });
        match self
            .agents
            .agents
            .iter_mut()
            .find(|existing| existing.id == setting.id)
        {
            Some(existing) if *existing == setting => return,
            Some(existing) => *existing = setting,
            None => self.agents.agents.push(setting),
        }
        if launch_changed && let Some(agent) = agent {
            self.set_connector_sign_in_required(agent, false);
        }
        self.sync_launch_settings();
        self.touch();
    }

    /// Keeps the modes a session offers, so that Settings can list them.
    pub(super) fn remember_modes(&mut self, agent: AgentId, state: &SessionConfigState) {
        let modes = state.options.iter().find_map(|option| match &option.control {
            ConfigControl::Select { choices, .. } if option.category == "mode" => Some(
                choices
                    .iter()
                    .map(|choice| AgentMode { id: choice.value.clone(), name: choice.label.clone() })
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        });
        if let Some(modes) = modes.filter(|modes| !modes.is_empty())
            && let Some(setting) = self.agents.get(agent).cloned()
        {
            self.upsert_agent_setting(AgentSetting { modes, ..setting });
        }
    }

    pub fn remove_connector(&mut self, agent: AgentId) -> bool {
        if self.is_remote() {
            return self.fwd_bool(Command::RemoveConnector { agent });
        }
        if self.agents.get(agent).is_none() {
            return false;
        }
        let id = agent.as_str();
        self.agents.agents.retain(|setting| setting.id != id);
        if !agent.is_profile() {
            self.agents.removed_builtins.push(agent);
        }
        self.launch_env.remove(&agent);
        self.set_connector_sign_in_required(agent, false);
        if self.ui.default_agent == Some(agent) {
            self.ui.default_agent = None;
        }
        self.sync_launch_settings();
        if self.import.agent == Some(agent) {
            self.close_import();
        }
        if let Some(job) = self.managed_jobs.get(&agent) {
            job.cancel.store(true, Ordering::SeqCst);
        }
        let live_segments = self
            .threads()
            .iter()
            .flat_map(|thread| &thread.segments)
            .filter(|segment| segment.agent == agent && self.workers.contains_key(&segment.id))
            .map(|segment| segment.id)
            .collect::<Vec<_>>();
        for segment in live_segments {
            self.handle_closed(segment, "the ACP connector was deleted".into());
            self.stop_worker(segment);
        }
        self.touch();
        true
    }
}
