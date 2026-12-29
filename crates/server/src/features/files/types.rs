use data2dash_protocol::files::{FileState, Preview, ReadOptions};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

#[derive(Deserialize, ToSchema)]
pub(super) struct CreateFileInput {
    /// The name of the file on the machine of the user. Its ending says the format.
    pub name: String,
    pub size: u64,
}

#[derive(Default, Deserialize, ToSchema)]
pub(super) struct ReadFileInput {
    #[serde(default)]
    pub options: ReadOptions,
    /// The file that this one is going to replace.
    #[serde(default)]
    pub replaces: Option<Uuid>,
}

#[derive(Serialize, ToSchema)]
pub(super) struct FileDetail {
    #[serde(flatten)]
    pub file: FileState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub preview: Option<Preview>,
}
