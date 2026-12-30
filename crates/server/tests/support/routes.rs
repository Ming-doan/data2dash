use data2dash_server::features::projects::ProjectPermission;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RouteAccess {
    Public,
    LoggedIn,
    Project(ProjectPermission),
}

use ProjectPermission::{
    BrowseSources, DeleteProject, EditDescriptions, LeaveProject, ManageMembers, ManageProject,
    ManageSources, RunQueries, ViewProject,
};
use RouteAccess::{LoggedIn, Project, Public};

/// Every HTTP operation and WebSocket endpoint of the server, paired with its required access.
pub const ROUTES: &[(&str, &str, RouteAccess)] = &[
    ("GET", "/api/v1", Public),
    ("POST", "/api/v1/auth/register", Public),
    ("POST", "/api/v1/auth/verify", Public),
    ("POST", "/api/v1/auth/resend", Public),
    ("POST", "/api/v1/auth/login", Public),
    ("POST", "/api/v1/auth/logout", Public),
    ("POST", "/api/v1/auth/forgot-password", Public),
    ("POST", "/api/v1/auth/reset-password", Public),
    ("GET", "/api/v1/auth/me", LoggedIn),
    ("PATCH", "/api/v1/auth/me", LoggedIn),
    ("GET", "/api/v1/auth/account", LoggedIn),
    ("DELETE", "/api/v1/auth/account", LoggedIn),
    ("POST", "/api/v1/auth/password", LoggedIn),
    ("GET", "/api/v1/auth/sessions", LoggedIn),
    ("DELETE", "/api/v1/auth/sessions", LoggedIn),
    ("DELETE", "/api/v1/auth/sessions/{id}", LoggedIn),
    ("GET", "/api/v1/auth/providers", Public),
    ("POST", "/api/v1/auth/oauth/{provider}/start", Public),
    ("GET", "/api/auth/{provider}/callback", Public),
    ("GET", "/api/sources/oauth/{provider}/callback", Public),
    ("GET", "/api/v1/auth/identities", LoggedIn),
    ("POST", "/api/v1/auth/identities/{provider}/link", LoggedIn),
    (
        "POST",
        "/api/v1/auth/identities/{provider}/unlink",
        LoggedIn,
    ),
    ("GET", "/api/v1/runners", LoggedIn),
    ("GET", "/api/v1/runners/install-guide", LoggedIn),
    ("POST", "/api/v1/runners", LoggedIn),
    ("PATCH", "/api/v1/runners/{id}", LoggedIn),
    ("DELETE", "/api/v1/runners/{id}", LoggedIn),
    ("POST", "/api/v1/runners/{id}/pairing-code", LoggedIn),
    ("GET", "/api/v1/runners/{id}/agent", LoggedIn),
    ("GET", "/api/v1/projects", LoggedIn),
    ("POST", "/api/v1/projects", LoggedIn),
    ("GET", "/api/v1/projects/{id}", Project(ViewProject)),
    ("PATCH", "/api/v1/projects/{id}", Project(ManageProject)),
    ("DELETE", "/api/v1/projects/{id}", Project(DeleteProject)),
    (
        "GET",
        "/api/v1/projects/{project_id}/members",
        Project(ViewProject),
    ),
    (
        "PATCH",
        "/api/v1/projects/{project_id}/members/{member_id}",
        Project(ManageMembers),
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/members/{member_id}",
        Project(ManageMembers),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/leave",
        Project(LeaveProject),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/members/log",
        Project(ManageMembers),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/invitations",
        Project(ManageMembers),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/invitations",
        Project(ManageMembers),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/invitations/{invitation_id}/resend",
        Project(ManageMembers),
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/invitations/{invitation_id}",
        Project(ManageMembers),
    ),
    ("POST", "/api/v1/invitations/accept", LoggedIn),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/oauth/{provider}",
        Project(ManageSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources/oauth/{provider}/start",
        Project(ManageSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/connectors",
        Project(ManageSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/import-files",
        Project(ManageSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources/test",
        Project(ManageSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources",
        Project(BrowseSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources",
        Project(ManageSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}",
        Project(BrowseSources),
    ),
    (
        "PATCH",
        "/api/v1/projects/{project_id}/sources/{source_id}",
        Project(ManageSources),
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/sources/{source_id}",
        Project(ManageSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources/{source_id}/test",
        Project(ManageSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources/{source_id}/refresh",
        Project(ManageSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}/selection",
        Project(ManageSources),
    ),
    (
        "PUT",
        "/api/v1/projects/{project_id}/sources/{source_id}/selection",
        Project(ManageSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}/schemas",
        Project(BrowseSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}/tables",
        Project(BrowseSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/columns",
        Project(BrowseSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}",
        Project(BrowseSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}/rows",
        Project(BrowseSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/catalog-search",
        Project(BrowseSources),
    ),
    (
        "PATCH",
        "/api/v1/projects/{project_id}/sources/{source_id}/tables/{table_id}",
        Project(EditDescriptions),
    ),
    (
        "PATCH",
        "/api/v1/projects/{project_id}/sources/{source_id}/columns/{column_id}",
        Project(EditDescriptions),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/files",
        Project(ManageSources),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/files/{file_id}",
        Project(ManageSources),
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/files/{file_id}",
        Project(ManageSources),
    ),
    (
        "PUT",
        "/api/v1/projects/{project_id}/files/{file_id}/pieces/{index}",
        Project(ManageSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/files/{file_id}/preview",
        Project(ManageSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/files/{file_id}/import",
        Project(ManageSources),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/query-runs",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/query-runs",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/query-runs/{run_id}",
        Project(RunQueries),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/query-runs/{run_id}/cancel",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/query-runs/{run_id}/rows",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/saved-queries",
        Project(RunQueries),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/saved-queries",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/saved-queries/{query_id}",
        Project(RunQueries),
    ),
    (
        "PATCH",
        "/api/v1/projects/{project_id}/saved-queries/{query_id}",
        Project(RunQueries),
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/saved-queries/{query_id}",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/chats",
        Project(RunQueries),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/chats",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/chats/{chat_id}",
        Project(RunQueries),
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/chats/{chat_id}",
        Project(RunQueries),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/chats/{chat_id}/messages",
        Project(RunQueries),
    ),
    (
        "DELETE",
        "/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}",
        Project(RunQueries),
    ),
    (
        "POST",
        "/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}/retry",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/chats/{chat_id}/turns/{turn_id}/events",
        Project(RunQueries),
    ),
    (
        "GET",
        "/api/v1/projects/{project_id}/chats/{chat_id}/results/{result_id}",
        Project(RunQueries),
    ),
    ("GET", "/ws/app", LoggedIn),
    ("GET", "/ws/runner", Public),
    ("GET", "/install.sh", Public),
    ("GET", "/install.sh.sha256", Public),
    ("GET", "/install.ps1", Public),
    ("GET", "/install.ps1.sha256", Public),
];
