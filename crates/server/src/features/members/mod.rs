//! Project members, role management, invitations, and membership audit log.

mod limits;
mod messages;
mod queries;
mod routes;

use std::time::Duration;

use utoipa_axum::{router::OpenApiRouter, routes};

pub use self::{
    limits::MemberLimits,
    queries::{
        OwnedProjectMember, member_project_ids, owned_project_members, scrub_deleted_user_events,
    },
};
use crate::{http::rate_limit, state::AppState};

const ACCEPT_BURST: u32 = 20;
const ACCEPT_REPLENISH: Duration = Duration::from_secs(6);

/// Member and invitation endpoints, all behind the login gate.
pub fn routes() -> OpenApiRouter<AppState> {
    let accept = OpenApiRouter::new()
        .routes(routes!(routes::accept_invitation))
        .layer(rate_limit::per_client(ACCEPT_REPLENISH, ACCEPT_BURST));

    OpenApiRouter::new()
        .routes(routes!(routes::list_members))
        .routes(routes!(routes::change_member_role, routes::remove_member))
        .routes(routes!(routes::leave_project))
        .routes(routes!(routes::list_member_log))
        .routes(routes!(routes::list_invitations, routes::create_invitation))
        .routes(routes!(routes::resend_invitation))
        .routes(routes!(routes::withdraw_invitation))
        .merge(accept)
}
