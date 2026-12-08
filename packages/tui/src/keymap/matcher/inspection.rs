//! Read-only projections of the compiled matcher; never replay input.
use super::{Binding, Context, InputState, Keymaps, Node};
use std::time::{Duration, Instant};

/// One available immediate edge of the active prefix or Hydra.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Continuation {
    /// Canonical next key, including Unicode keys.
    pub key: String,
    /// Binding hint or semantic target.
    pub label: String,
    /// Number of enabled leaf bindings below this edge.
    pub available: usize,
    /// True when this edge leads to another prefix.
    pub group: bool,
}

/// Current-context disposition of a published binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BindingStatus {
    /// This layer supplies the current first-key match.
    Active,
    /// An earlier layer owns the first key.
    Shadowed(String),
    /// The layer or its condition is inactive in this context.
    Inactive,
    /// The binding explicitly delegates to the next layer.
    Unbound,
    /// The effective target's action provider is currently unavailable.
    Unavailable,
}

/// Stable identity and provenance for the rich Keymap browser.
#[derive(Clone, Debug)]
pub struct BindingEntry {
    /// Scope-qualified identity, independent of terminal width.
    pub identity: String,
    /// Global, mode, buffer or Hydra scope.
    pub layer: String,
    /// Compiled binding with its source and arguments.
    pub binding: Binding,
    /// Disposition relative to the captured input context.
    pub status: BindingStatus,
}

impl InputState {
    /// Start of the active prefix or Hydra, for a one-shot hint deadline.
    pub fn hint_started(&self) -> Option<Instant> {
        if self.pending.is_empty() {
            self.hydra.as_ref().and(self.entered)
        } else {
            self.pending_since
        }
    }
}

impl Keymaps {
    pub(super) fn layers(
        &self,
        state: &InputState,
        ctx: &Context,
    ) -> Vec<String> {
        let mut layers = vec![];
        if let Some(hydra) = &state.hydra {
            layers.push(format!("hydra:{hydra}"));
        }
        if let Some(transient) = &ctx.transient {
            self.inherited(transient, &mut layers);
        }
        layers.push(format!("buffer:{}", ctx.key));
        if let Some(rule) =
            self.config.buffers.iter().find(|r| r.buffer == ctx.key)
        {
            for mode in &rule.minor_modes {
                self.inherited(mode, &mut layers);
            }
        }
        self.inherited(&self.mode(state, ctx), &mut layers);
        layers.push("global".into());
        layers
    }

    /// Available next keys derived directly from the active compiled node.
    pub fn continuations(&self, state: &InputState) -> Vec<Continuation> {
        self.continuations_available(state, &Default::default())
    }

    pub(crate) fn continuations_available(
        &self,
        state: &InputState,
        unavailable: &std::collections::BTreeMap<String, String>,
    ) -> Vec<Continuation> {
        let Some(ctx) = &state.context else {
            return vec![];
        };
        let layer = state.layer.clone().or_else(|| {
            state.hydra.as_ref().map(|name| format!("hydra:{name}"))
        });
        let Some(node) = layer
            .as_deref()
            .and_then(|l| self.node(l))
            .and_then(|node| node.at(&state.pending))
        else {
            return vec![];
        };
        node.children
            .iter()
            .filter_map(|(key, node)| {
                let available = enabled_count(node, ctx, unavailable);
                (available > 0).then(|| Continuation {
                    key: key.clone(),
                    label: node
                        .binding
                        .as_ref()
                        .map(binding_label)
                        .unwrap_or_default(),
                    available,
                    group: node.binding.is_none(),
                })
            })
            .collect()
    }

    /// Whether an actual input expiry requires clock advancement.
    pub fn expiry_timer_active(&self, state: &InputState) -> bool {
        (!state.pending.is_empty() && self.config.prefix_timeout_ms.is_some())
            || state
                .hydra
                .as_ref()
                .and_then(|name| self.config.hydras.get(name))
                .is_some_and(|hydra| hydra.timeout_ms.is_some())
    }

    /// Hint delay is finite; drawing the hint needs no continuing timer.
    pub fn hint_due(&self, state: &InputState, delay_ms: u64) -> bool {
        state.hint_started().is_some_and(|start| {
            start.elapsed() >= Duration::from_millis(delay_ms)
        })
    }

    /// Full compiled directory with active/shadowed status and stable anchors.
    pub fn binding_entries(&self, state: &InputState) -> Vec<BindingEntry> {
        let mut rows = vec![];
        self.collect_entries("global", &self.global, state, &mut rows);
        for (prefix, nodes) in [
            ("mode", &self.modes),
            ("buffer", &self.buffers),
            ("hydra", &self.hydras),
        ] {
            for (name, node) in nodes {
                self.collect_entries(
                    &format!("{prefix}:{name}"),
                    node,
                    state,
                    &mut rows,
                );
            }
        }
        let overridden = self
            .sources
            .iter()
            .enumerate()
            .filter_map(|(index, (layer, binding))| {
                let winner = rows.iter().find(|row| {
                    &row.layer == layer && row.binding.keys == binding.keys
                })?;
                if winner.binding.origin == binding.origin {
                    return None;
                }
                Some(BindingEntry {
                    identity: format!(
                        "{}\0overridden:{index}",
                        winner.identity
                    ),
                    layer: layer.clone(),
                    binding: binding.clone(),
                    status: BindingStatus::Shadowed(format!(
                        "{} · {}",
                        layer, winner.binding.origin
                    )),
                })
            })
            .collect::<Vec<_>>();
        rows.extend(overridden);
        rows.sort_by(|a, b| {
            a.layer
                .cmp(&b.layer)
                .then_with(|| a.binding.keys.cmp(&b.binding.keys))
        });
        rows
    }

    pub(crate) fn record_sources(&mut self, configs: &[super::Config]) {
        self.sources.clear();
        for config in configs {
            self.sources.extend(
                config.global.iter().cloned().map(|b| ("global".into(), b)),
            );
            for (name, mode) in &config.modes {
                self.sources.extend(
                    mode.bindings
                        .iter()
                        .cloned()
                        .map(|b| (format!("mode:{name}"), b)),
                );
            }
            for buffer in &config.buffers {
                self.sources.extend(
                    buffer
                        .bindings
                        .iter()
                        .cloned()
                        .map(|b| (format!("buffer:{}", buffer.buffer), b)),
                );
            }
            for (name, hydra) in &config.hydras {
                self.sources.extend(
                    hydra
                        .heads
                        .iter()
                        .cloned()
                        .map(|b| (format!("hydra:{name}"), b)),
                );
            }
        }
    }

    fn collect_entries(
        &self,
        layer: &str,
        node: &Node,
        state: &InputState,
        rows: &mut Vec<BindingEntry>,
    ) {
        if let Some(binding) = &node.binding {
            rows.push(BindingEntry {
                identity: format!("{layer}\0{}", binding.keys.join("\0")),
                layer: layer.into(),
                status: self.binding_status(layer, binding, state),
                binding: binding.clone(),
            });
        }
        for child in node.children.values() {
            self.collect_entries(layer, child, state, rows);
        }
    }

    fn binding_status(
        &self,
        layer: &str,
        binding: &Binding,
        state: &InputState,
    ) -> BindingStatus {
        if binding.unbind {
            return BindingStatus::Unbound;
        }
        let Some(ctx) = &state.context else {
            return BindingStatus::Inactive;
        };
        if !binding.when.matches(ctx) {
            return BindingStatus::Inactive;
        }
        let layers = self.layers(state, ctx);
        if !layers.iter().any(|l| l == layer) {
            return BindingStatus::Inactive;
        }
        let stroke = &binding.keys[0];
        // The terminal's safety entry is selected before every normal layer.
        if let Some(safety) = self.config.global.iter().find(|b| {
            b.keys == [stroke.clone()]
                && b.action
                    .as_deref()
                    .is_some_and(|a| matches!(a, "ui.quit" | "ui.cancel"))
        }) {
            return if layer == "global" && safety.keys == binding.keys {
                BindingStatus::Active
            } else {
                BindingStatus::Shadowed("global:safety".into())
            };
        }
        for candidate in layers {
            if let Some(node) = self
                .node(&candidate)
                .and_then(|node| node.children.get(stroke))
                .filter(|node| node.enabled(ctx))
            {
                if node.binding.as_ref().is_some_and(|b| b.unbind) {
                    continue;
                }
                return if candidate == layer {
                    BindingStatus::Active
                } else {
                    BindingStatus::Shadowed(candidate)
                };
            }
            if candidate.starts_with("hydra:") {
                return BindingStatus::Shadowed(candidate);
            }
        }
        BindingStatus::Inactive
    }
}

fn enabled_count(
    node: &Node,
    ctx: &Context,
    unavailable: &std::collections::BTreeMap<String, String>,
) -> usize {
    usize::from(node.binding.as_ref().is_some_and(|b| {
        !b.unbind
            && b.when.matches(ctx)
            && match b.target() {
                Ok(super::super::Target::Action(action, _)) => {
                    !unavailable.contains_key(&action)
                }
                _ => true,
            }
    })) + node
        .children
        .values()
        .map(|n| enabled_count(n, ctx, unavailable))
        .sum::<usize>()
}

/// Human-readable semantic label shared by both key discovery views.
pub fn binding_label(binding: &Binding) -> String {
    if !binding.hint.is_empty() {
        return binding.hint.clone();
    }
    binding
        .action
        .clone()
        .or_else(|| binding.hydra.as_ref().map(|h| format!("Hydra: {h}")))
        .or_else(|| binding.mode.as_ref().map(|m| format!("Mode: {m}")))
        .unwrap_or_else(|| {
            if binding.unbind { "unbind" } else { "consume" }.into()
        })
}
