//! Maquina de estados pura (100% safe Rust, sem FFI) para controle de pausa composta.

/// Politica configuravel para ativar/desativar fontes automaticas de pausa.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GuardPolicy {
    pub pause_on_battery: bool,
    pub pause_on_occlusion: bool,
}

impl Default for GuardPolicy {
    fn default() -> Self {
        Self {
            pause_on_battery: true,
            pause_on_occlusion: true,
        }
    }
}

/// Motivos ativos que exigem pausa real da decodificacao (`mpv pause=yes`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PauseReasons {
    pub manual: bool,
    pub on_battery: bool,
    pub occluded: bool,
    pub session_locked: bool,
}

impl PauseReasons {
    /// Retorna `true` se qualquer motivo de pausa estiver ativo.
    pub fn is_paused(self) -> bool {
        self.manual || self.on_battery || self.occluded || self.session_locked
    }

    /// Formata os motivos ativos para log enxuto no console.
    pub fn format_active(self) -> String {
        let mut active = Vec::with_capacity(4);
        if self.manual {
            active.push("manual");
        }
        if self.on_battery {
            active.push("on_battery");
        }
        if self.occluded {
            active.push("occluded");
        }
        if self.session_locked {
            active.push("session_locked");
        }
        active.join(", ")
    }
}

/// Controlador puro que aplica `GuardPolicy` sobre `PauseReasons`.
#[derive(Debug, Clone)]
pub struct GuardState {
    policy: GuardPolicy,
    reasons: PauseReasons,
}

impl GuardState {
    pub fn new(policy: GuardPolicy) -> Self {
        Self {
            policy,
            reasons: PauseReasons::default(),
        }
    }

    pub fn policy(&self) -> GuardPolicy {
        self.policy
    }

    pub fn reasons(&self) -> PauseReasons {
        self.reasons
    }

    pub fn is_paused(&self) -> bool {
        self.reasons.is_paused()
    }

    pub fn set_policy(&mut self, policy: GuardPolicy) {
        self.policy = policy;
        if !policy.pause_on_battery {
            self.reasons.on_battery = false;
        }
        if !policy.pause_on_occlusion {
            self.reasons.occluded = false;
        }
    }

    pub fn toggle_manual(&mut self) -> bool {
        self.reasons.manual = !self.reasons.manual;
        self.reasons.manual
    }

    #[allow(dead_code)]
    pub fn set_manual(&mut self, manual: bool) {
        self.reasons.manual = manual;
    }

    pub fn set_on_battery(&mut self, raw_on_battery: bool) {
        self.reasons.on_battery = self.policy.pause_on_battery && raw_on_battery;
    }

    pub fn set_occluded(&mut self, raw_occluded: bool) {
        self.reasons.occluded = self.policy.pause_on_occlusion && raw_occluded;
    }

    pub fn set_session_locked(&mut self, locked: bool) {
        self.reasons.session_locked = locked;
    }
}

#[cfg(test)]
mod tests {
    use super::{GuardPolicy, GuardState, PauseReasons};

    #[test]
    fn default_state_is_running() {
        let state = GuardState::new(GuardPolicy::default());
        assert!(!state.is_paused());
        assert_eq!(state.reasons(), PauseReasons::default());
        assert_eq!(state.reasons().format_active(), "");
    }

    #[test]
    fn single_reason_pauses_and_resumes() {
        let mut state = GuardState::new(GuardPolicy::default());

        state.set_occluded(true);
        assert!(state.is_paused());
        assert_eq!(state.reasons().format_active(), "occluded");

        state.set_occluded(false);
        assert!(!state.is_paused());
    }

    #[test]
    fn multiple_simultaneous_reasons_only_resume_when_all_cleared() {
        let mut state = GuardState::new(GuardPolicy::default());

        state.set_on_battery(true);
        state.set_occluded(true);
        state.set_session_locked(true);
        assert!(state.is_paused());
        assert_eq!(
            state.reasons().format_active(),
            "on_battery, occluded, session_locked"
        );

        // Saiu da tela cheia, mas continua na bateria e bloqueado -> permanece pausado.
        state.set_occluded(false);
        assert!(state.is_paused());
        assert_eq!(state.reasons().format_active(), "on_battery, session_locked");

        // Desbloqueou a sessao, mas continua na bateria -> permanece pausado.
        state.set_session_locked(false);
        assert!(state.is_paused());
        assert_eq!(state.reasons().format_active(), "on_battery");

        // Conectou na tomada -> todos os motivos limpos, retoma!
        state.set_on_battery(false);
        assert!(!state.is_paused());
    }

    #[test]
    fn manual_pause_holds_even_when_automatic_reasons_clear() {
        let mut state = GuardState::new(GuardPolicy::default());

        state.set_manual(true);
        state.set_occluded(true);
        assert!(state.is_paused());

        state.set_occluded(false);
        assert!(state.is_paused());
        assert_eq!(state.reasons().format_active(), "manual");

        state.set_manual(false);
        assert!(!state.is_paused());
    }

    #[test]
    fn disabled_policies_ignore_battery_and_occlusion_but_keep_session_lock() {
        let mut state = GuardState::new(GuardPolicy {
            pause_on_battery: false,
            pause_on_occlusion: false,
        });

        state.set_on_battery(true);
        state.set_occluded(true);
        assert!(!state.is_paused());

        // Lock screen continua pausando obrigatoriamente mesmo com flags desligadas.
        state.set_session_locked(true);
        assert!(state.is_paused());
        assert_eq!(state.reasons().format_active(), "session_locked");

        state.set_session_locked(false);
        assert!(!state.is_paused());
    }

    #[test]
    fn set_policy_and_toggle_manual_update_reasons_consistently() {
        let mut state = GuardState::new(GuardPolicy::default());
        state.set_on_battery(true);
        state.set_occluded(true);
        assert!(state.is_paused());

        // Desabilitar bateria via reload limpa `on_battery`, mas mantem `occluded`.
        state.set_policy(GuardPolicy {
            pause_on_battery: false,
            pause_on_occlusion: true,
        });
        assert!(state.is_paused());
        assert_eq!(state.reasons().format_active(), "occluded");

        // Desabilitar oclusao limpa o ultimo motivo automatico.
        state.set_policy(GuardPolicy {
            pause_on_battery: false,
            pause_on_occlusion: false,
        });
        assert!(!state.is_paused());

        // Toggle manual na bandeja pausa e retoma.
        assert!(state.toggle_manual());
        assert!(state.is_paused());
        assert!(!state.toggle_manual());
        assert!(!state.is_paused());
    }
}
