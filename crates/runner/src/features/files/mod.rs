//! Protocol handlers for uploaded files.

use std::sync::Arc;

use bytes::Bytes;
use data2dash_protocol::{
    Failure, Handlers, Incoming,
    files::{
        CreateFile, DeleteFile, DeleteFileAnswer, FileState, GetFile, ImportFile, PIECE_BYTES,
        PreviewFile, PutPiece, PutPieceAnswer,
    },
};

use super::FeatureContext;
use crate::files::{Files, Kind};

pub fn handlers(context: &FeatureContext) -> Handlers {
    let create_files = Arc::clone(&context.files);
    let get_files = Arc::clone(&context.files);
    let put_files = Arc::clone(&context.files);
    let preview_files = Arc::clone(&context.files);
    let import_files = Arc::clone(&context.files);
    let delete_files = Arc::clone(&context.files);

    Handlers::new()
        .on(move |req: CreateFile, _| {
            let files = Arc::clone(&create_files);
            async move { files.create(req.project_id, &req.name, req.size) }
        })
        .on(move |req: GetFile, incoming: Incoming<GetFile>| {
            let files = Arc::clone(&get_files);
            async move { handle_get(&files, req, &incoming).await }
        })
        .on(move |req: PutPiece, incoming: Incoming<PutPiece>| {
            let files = Arc::clone(&put_files);
            async move { handle_put_piece(files, req, &incoming).await }
        })
        .on(move |req: PreviewFile, _| {
            let files = Arc::clone(&preview_files);
            async move {
                files.start(
                    Kind::Preview,
                    req.project_id,
                    req.file_id,
                    req.options,
                    req.replaces,
                )
            }
        })
        .on(move |req: ImportFile, _| {
            let files = Arc::clone(&import_files);
            async move {
                files.start(
                    Kind::Import,
                    req.project_id,
                    req.file_id,
                    req.options,
                    req.replaces,
                )
            }
        })
        .on(move |req: DeleteFile, _| {
            let files = Arc::clone(&delete_files);
            async move {
                files.delete(req.project_id, req.file_id)?;
                Ok::<_, Failure>(DeleteFileAnswer {})
            }
        })
}

async fn handle_get(
    files: &Files,
    req: GetFile,
    incoming: &Incoming<GetFile>,
) -> Result<FileState, Failure> {
    let (state, preview) = files.get(req.project_id, req.file_id)?;
    if let Some(preview) = preview {
        let mut preview = Bytes::from(preview);
        while !preview.is_empty() {
            let chunk = preview.split_to(preview.len().min(64 * 1024));
            incoming.send(chunk).await?;
        }
    }
    Ok(state)
}

async fn handle_put_piece(
    files: Arc<Files>,
    req: PutPiece,
    incoming: &Incoming<PutPiece>,
) -> Result<PutPieceAnswer, Failure> {
    let mut piece = Vec::with_capacity(PIECE_BYTES as usize);
    while let Some(bytes) = incoming.receive().await? {
        if (piece.len() + bytes.len()) as u64 > PIECE_BYTES {
            return Err(Failure::new("piece_invalid", "the piece is too large"));
        }
        piece.extend_from_slice(&bytes);
    }
    tokio::task::spawn_blocking(move || {
        files.put_piece(req.project_id, req.file_id, req.index, &req.sha256, &piece)
    })
    .await
    .map_err(|_| Failure::new(Failure::INTERNAL, "cannot store the piece"))??;
    Ok(PutPieceAnswer {})
}
