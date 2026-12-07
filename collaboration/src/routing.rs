//! 原消息路由、幂等去重与恢复规则。
use crate::*;
use std::collections::{BTreeMap, BTreeSet};

/// 路由事实与稳定投递身份的同步操作。
pub trait CollaborationRoutingExt {
    /// 协调者选择接收者；重放相同决定返回空集合。
    #[allow(clippy::too_many_arguments)]
    fn route_recipients(
        &self,
        group: Id,
        message: Id,
        revision: u64,
        routing_revision: u64,
        mentions: &[Mention],
        principal: &Principal,
    ) -> Result<Vec<Id>, Failure>;
    /// 一次提交路由事实及新增投递。
    fn commit_route(
        &mut self,
        decision: RoutingDecision,
        deliveries: Vec<Delivery>,
    ) -> Result<(), Failure>;
    /// 核对恢复路由的连续修订、来源与接收者。
    fn validate_routes(&self) -> Result<(), Failure>;
}

fn check_budget(
    state: &State,
    group: Id,
    root: Id,
    additional: usize,
) -> Result<(), Failure> {
    let maximum = state.group(group)?.budget.max_deliveries;
    let used = state
        .messages
        .iter()
        .filter(|message| message.root == root)
        .try_fold(additional, |total, message| {
            total.checked_add(message.deliveries.len())
        });
    if used.is_none_or(|used| used > maximum) {
        return Err(Failure::BudgetExceeded { root });
    }
    Ok(())
}

impl CollaborationRoutingExt for State {
    fn route_recipients(
        &self,
        group: Id,
        message: Id,
        revision: u64,
        routing_revision: u64,
        mentions: &[Mention],
        principal: &Principal,
    ) -> Result<Vec<Id>, Failure> {
        let current = self.require_member(group, principal)?;
        if let Principal::Agent { agent, .. } = principal
            && *agent != current.coordinator
        {
            return Err(Failure::PermissionDenied { group });
        }
        if current.revision != revision {
            return Err(Failure::Conflict {
                expected: revision,
                actual: current.revision,
            });
        }
        if mentions.is_empty() {
            return Err(invalid("路由需要明确接收者"));
        }
        let original = self.message(group, message)?;
        let mut recipients = self.recipients(group, principal, "", mentions)?;
        let routes: Vec<_> = self
            .routes
            .iter()
            .filter(|r| r.group == group && r.message == message)
            .collect();
        let actual = routes.len() as u64;
        if routing_revision != actual {
            if let Some(previous) = routes.iter().find(|route| {
                route.routing_revision == routing_revision
                    && route.source == *principal
                    && route.revision == revision
            }) {
                let historical_new: BTreeSet<_> = recipients
                    .iter()
                    .filter(|agent| {
                        routes.iter().any(|route| {
                            route.routing_revision >= routing_revision
                                && route.recipients.contains(agent)
                        }) || !original
                            .deliveries
                            .iter()
                            .any(|delivery| delivery.agent == **agent)
                    })
                    .copied()
                    .collect();
                if historical_new
                    == previous.recipients.iter().copied().collect()
                {
                    return Ok(Vec::new());
                }
            }
            return Err(Failure::Conflict {
                expected: routing_revision,
                actual,
            });
        }
        recipients.retain(|agent| {
            !original
                .deliveries
                .iter()
                .any(|delivery| delivery.agent == *agent)
        });
        check_budget(self, group, original.root, recipients.len())?;
        Ok(recipients)
    }

    fn commit_route(
        &mut self,
        decision: RoutingDecision,
        deliveries: Vec<Delivery>,
    ) -> Result<(), Failure> {
        validate_route(self, &decision, &deliveries)?;
        let original = self
            .messages
            .iter_mut()
            .find(|message| {
                message.id == decision.message
                    && message.group == decision.group
            })
            .expect("路由预检已确认原消息存在");
        original.deliveries.extend(deliveries);
        self.routes.push(decision);
        Ok(())
    }

    fn validate_routes(&self) -> Result<(), Failure> {
        let mut routed = BTreeSet::new();
        let mut revisions = BTreeMap::new();
        for decision in &self.routes {
            let group = self.group(decision.group)?;
            let message = self.message(decision.group, decision.message)?;
            let expected = revisions
                .entry((decision.group, decision.message))
                .or_insert(0u64);
            if decision.routing_revision != *expected {
                return Err(invalid("消息路由修订须连续"));
            }
            *expected += 1;
            if decision.recipients.is_empty()
                || decision.revision > group.revision
            {
                return Err(invalid("路由修订或接收者无效"));
            }
            if let Principal::Agent { agent, .. } = decision.source
                && agent != group.coordinator
            {
                return Err(Failure::PermissionDenied { group: group.id });
            }
            for agent in &decision.recipients {
                if !routed.insert((decision.message, *agent))
                    || !message
                        .deliveries
                        .iter()
                        .any(|delivery| delivery.agent == *agent)
                {
                    return Err(invalid("路由接收者重复或缺少原投递"));
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn validate_route(
    state: &State,
    decision: &RoutingDecision,
    deliveries: &[Delivery],
) -> Result<(), Failure> {
    if deliveries.is_empty() {
        return Err(invalid("路由提交须包含新增投递"));
    }
    let mentions = deliveries
        .iter()
        .map(|delivery| Mention::Agent {
            agent: delivery.agent,
        })
        .collect::<Vec<_>>();
    let expected = state.route_recipients(
        decision.group,
        decision.message,
        decision.revision,
        decision.routing_revision,
        &mentions,
        &decision.source,
    )?;
    let recipients =
        decision.recipients.iter().copied().collect::<BTreeSet<_>>();
    let received = deliveries.iter().map(|d| d.agent).collect::<BTreeSet<_>>();
    if recipients.len() != decision.recipients.len()
        || received.len() != deliveries.len()
        || recipients != received
        || expected.into_iter().collect::<BTreeSet<_>>() != received
    {
        return Err(invalid("路由决定与新增稳定投递不一致"));
    }
    Ok(())
}
