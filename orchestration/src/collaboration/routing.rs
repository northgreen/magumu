//! 原消息接收者的结构化选择；预算、修订与稳定身份在提交点检查。
use super::state::invalid;
use super::*;
use crate::Id;
use std::collections::BTreeSet;

impl State {
    /// 协调者提交明确接收者；当前已有投递的目标保持原身份。
    pub fn route_recipients(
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
            .filter(|route| route.group == group && route.message == message)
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
        self.check_route_budget(group, original.root, recipients.len())?;
        Ok(recipients)
    }

    fn check_route_budget(
        &self,
        group: Id,
        root: Id,
        additional: usize,
    ) -> Result<(), Failure> {
        let used = self
            .messages
            .iter()
            .filter(|message| message.root == root)
            .try_fold(additional, |total, message| {
                total.checked_add(message.deliveries.len())
            });
        if used.is_none_or(|used| {
            used > self.group(group).unwrap().budget.max_deliveries
        }) {
            return Err(Failure::BudgetExceeded { root });
        }
        Ok(())
    }

    /// 路由事实与新增投递一次提交，原作者、正文及已有回执保持原样。
    pub fn commit_route(
        &mut self,
        decision: RoutingDecision,
        deliveries: Vec<Delivery>,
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
        let expected = self.route_recipients(
            decision.group,
            decision.message,
            decision.revision,
            decision.routing_revision,
            &mentions,
            &decision.source,
        )?;
        let recipients =
            decision.recipients.iter().copied().collect::<BTreeSet<_>>();
        let received = deliveries
            .iter()
            .map(|delivery| delivery.agent)
            .collect::<BTreeSet<_>>();
        if recipients.len() != decision.recipients.len()
            || received.len() != deliveries.len()
            || recipients != received
            || expected.into_iter().collect::<BTreeSet<_>>() != received
        {
            return Err(invalid("路由决定与新增稳定投递不一致"));
        }
        let original = self
            .messages
            .iter_mut()
            .find(|message| {
                message.id == decision.message
                    && message.group == decision.group
            })
            .unwrap();
        original.deliveries.extend(deliveries);
        self.routes.push(decision);
        Ok(())
    }

    /// 恢复的路由只能引用同群原消息及真实存在的投递。
    pub fn validate_routes(&self) -> Result<(), Failure> {
        let mut routed = BTreeSet::new();
        let mut revisions = std::collections::BTreeMap::new();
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
