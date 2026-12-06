//! 群协作的领域值与同步状态操作。
mod automatic;
mod state;
mod types;

pub use state::State;
pub use types::{
    Action, AutomaticRule, AutomaticSource, Budget, Delivery, DeliveryBlock,
    DeliveryState, Failure, Group, GroupMessage, Member, MemberGroup, Mention,
    Origin, Principal, TaskLink, TaskOperation,
};

#[cfg(test)]
mod tests;

#[cfg(test)]
mod automatic_tests;
