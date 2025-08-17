use crate::ParsedProtos;

pub enum Message {
    ParsedProtobufWrite(ParsedProtos),
    ParsedProtobufRead(ParsedProtos),
    ParseError(std::path::PathBuf, anyhow::Error),
}

pub(crate) fn select_file(
    name: &str,
    readonly: bool,
    msg_tx: &std::sync::mpsc::Sender<Message>,
    ui: &mut eframe::egui::Ui,
    runtime: &tokio::runtime::Runtime,
) {
    if ui.button(name).clicked() {
        let dir = std::env::home_dir().unwrap_or(std::path::PathBuf::from("/"));

        let task = rfd::AsyncFileDialog::new()
            .add_filter("Protobuf files", &["proto"])
            .set_directory(dir)
            .pick_file();

        let msg_tx = msg_tx.clone();
        runtime.spawn(async move {
            let file = task.await;

            if let Some(file) = file {
                let _ = match parse_proto_file(file, readonly).await {
                    Ok(parsed) => {
                        if readonly {
                            msg_tx.send(Message::ParsedProtobufRead(parsed))
                        } else {
                            msg_tx.send(Message::ParsedProtobufWrite(parsed))
                        }
                    }
                    Err((file_path, err)) => msg_tx.send(Message::ParseError(file_path, err)),
                };
            }
        });
    }
}

async fn parse_proto_file(
    file: rfd::FileHandle,
    readonly: bool,
) -> Result<ParsedProtos, (std::path::PathBuf, anyhow::Error)> {
    let mut include_path = file.path().components();
    let _ = include_path.next_back();
    let include_path = include_path.as_path();

    macro_rules! map_err {
        () => {
            |e| {
                let file_path = file.path().to_owned();
                (file_path, e.into())
            }
        };
    }

    let parsed = protobuf_parse::Parser::new()
        .pure()
        .includes(include_path)
        .input(file.path())
        .parse_and_typecheck()
        .map_err(map_err!())?;

    let fds = protobuf::reflect::FileDescriptor::new_dynamic_fds(parsed.file_descriptors, &[])
        .map_err(map_err!())?;

    let sorted = fds
        .into_iter()
        .map(|fd| match crate::topo_sort::order_protoc_types(&fd) {
            Ok(ord) => Ok((fd, ord)),
            Err(e) => Err(e),
        })
        .collect::<anyhow::Result<Vec<_>>>()
        .map_err(map_err!())?;

    Ok(ParsedProtos::new(sorted, readonly))
}
