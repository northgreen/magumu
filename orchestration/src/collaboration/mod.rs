//! 群协作的领域值与同步状态操作。
mod automatic;
mod routing;
mod state;
mod types;

pub use state::State;
pub use types::{
    Action, AutomaticRule, AutomaticSource, Budget, Delivery, DeliveryBlock,
    DeliveryState, Failure, Group, GroupMessage, Member, MemberGroup, Mention,
    Origin, Principal, RoutingDecision, TaskLink, TaskOperation,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod automatic_tests;
#[cfg(test)]
mod routing_tests;
