//! One page of the rows of a table. The rows go to the server as data. Nothing of them is logged,
//! and an error carries only its code, because the text of a database can hold values.

mod page;

use data2dash_protocol::{
    Bytes, Failure, Handlers, Incoming,
    preview::{CURSOR_INVALID, PreviewRows, PreviewRowsAnswer, SORT_NOT_ALLOWED},
    sources::ConnectorErrorCode,
};

use super::{
    FeatureContext,
    sources::{config_failure, find_connector, secret_failure},
};
use crate::connectors::{
    ConnectorContext, ConnectorError, SortDirection, SortSpec, TableRef, check_fields,
    source_secrets::SecretBinding,
};

pub fn handlers(context: &FeatureContext) -> Handlers {
    let context = context.clone();
    Handlers::new().on(
        move |request: PreviewRows, incoming: Incoming<PreviewRows>| {
            let context = context.clone();
            async move { handle(&context, request, &incoming).await }
        },
    )
}

async fn handle(
    context: &FeatureContext,
    request: PreviewRows,
    incoming: &Incoming<PreviewRows>,
) -> Result<PreviewRowsAnswer, Failure> {
    let connector = find_connector(context, &request.kind)?;
    let descriptor = connector.descriptor();
    check_fields(&descriptor, &request.config).map_err(config_failure)?;
    connector
        .validate_config(&request.config)
        .map_err(config_failure)?;
    if !descriptor.supports_preview {
        return Err(failure(ConnectorErrorCode::Unsupported.as_str()));
    }
    let binding = SecretBinding::new(request.project_id, &descriptor, &request.config);
    let secrets = context
        .source_secrets
        .load(request.source_id, &binding)
        .map_err(secret_failure)?;
    let project_dir = context.projects.get(request.project_id).ok().flatten();
    let source = ConnectorContext {
        project_id: request.project_id,
        source_id: Some(request.source_id),
        config: &request.config,
        secrets: &secrets,
        project_dir: project_dir.as_ref(),
        cancel: incoming.stop().clone(),
    };

    let cursor = request
        .cursor
        .as_deref()
        .map(|text| page::decode_cursor(text).ok_or_else(|| failure(CURSOR_INVALID)))
        .transpose()?;
    let had_cursor = cursor.is_some();
    let table = TableRef {
        database_name: request.database_name,
        schema_name: request.schema_name,
        name: request.table_name,
    };
    let sort = request
        .sort
        .into_iter()
        .map(|sort| SortSpec {
            column: sort.column,
            direction: if sort.descending {
                SortDirection::Desc
            } else {
                SortDirection::Asc
            },
        })
        .collect();

    let page = page::read(connector.as_ref(), &source, table, sort, cursor)
        .await
        .map_err(|error: ConnectorError| {
            if error.hint_key.as_deref() == Some(SORT_NOT_ALLOWED) {
                failure(SORT_NOT_ALLOWED)
            // A connector refuses a page marker as a setting that it cannot use.
            } else if had_cursor && error.code == ConnectorErrorCode::InvalidConfig {
                failure(CURSOR_INVALID)
            } else {
                failure(error.code.as_str())
            }
        })?;
    let bytes =
        serde_json::to_vec(&page).map_err(|_| failure(ConnectorErrorCode::Internal.as_str()))?;
    incoming
        .send(Bytes::from(bytes))
        .await
        .map_err(|_| failure(ConnectorErrorCode::Cancelled.as_str()))?;
    Ok(PreviewRowsAnswer {})
}

fn failure(code: &str) -> Failure {
    Failure::new(code, "the rows could not be read")
}
