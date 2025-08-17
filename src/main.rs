use eframe::egui;
pub(crate) mod files;
pub(crate) mod protos;
pub(crate) mod topo_sort;

fn main() {
    let native_options = eframe::NativeOptions::default();
    eframe::run_native(
        "",
        native_options,
        Box::new(|_cc| Ok(Box::new(App::default()))),
    )
    .unwrap();
}

use files::Message;
pub use protos::ParsedProtos;

pub struct App {
    message_channel: (
        std::sync::mpsc::Sender<Message>,
        std::sync::mpsc::Receiver<Message>,
    ),
    runtime: tokio::runtime::Runtime,
    parsed_write_protos: Option<ParsedProtos>,
    parsed_read_protos: Option<ParsedProtos>,
    serial_port: Option<Box<dyn serialport::SerialPort>>,
}

impl Default for App {
    fn default() -> Self {
        Self {
            message_channel: std::sync::mpsc::channel(),
            runtime: tokio::runtime::Runtime::new().unwrap(),

            parsed_write_protos: None,
            parsed_read_protos: None,

            serial_port: None,
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        ctx.request_repaint();

        while let Ok(msg) = self.message_channel.1.try_recv() {
            match msg {
                Message::ParsedProtobufWrite(parsed) => self.parsed_write_protos = Some(parsed),
                Message::ParsedProtobufRead(parsed) => self.parsed_read_protos = Some(parsed),
                Message::ParseError(path, err) => {
                    println!("err when parsing protobuf in path {path:?}: {err}");
                }
            }
        }

        egui::CentralPanel::default().show(ctx, |ui| {
            files::select_file(
                "Open write file...",
                false,
                &self.message_channel.0,
                ui,
                &self.runtime,
            );
            files::select_file(
                "Open read file...",
                true,
                &self.message_channel.0,
                ui,
                &self.runtime,
            );

            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    if let Some(protobuf) = self.parsed_write_protos.as_mut() {
                        protobuf.display(ui);
                    }
                });

                if self.parsed_write_protos.is_some() && self.parsed_read_protos.is_some() {
                    ui.separator();
                }

                ui.vertical(|ui| {
                    if let Some(protobuf) = self.parsed_read_protos.as_mut() {
                        #[cfg(feature = "reflect")]
                        if let Some(buf) = self.parsed_write_protos.as_ref().map(|pb| &pb.write_buf)
                        {
                            ui.label(format!("received (len: {}): {buf:?}", buf.len()));
                            match protobuf.parse_from_buf(buf) {
                                Ok(Some(_)) => {}
                                Err(e) => {
                                    ui.label(format!("error during parsing: {e}"));
                                }
                                _ => (),
                            }
                        }

                        #[cfg(not(feature = "reflect"))]
                        {
                            let buf = &*protobuf.read_buf;
                            ui.label(format!("received (len: {}): {buf:?}", buf.len()));
                            match protobuf.parse_from_self_buf() {
                                Ok(Some(_)) => {}
                                Err(e) => {
                                    ui.label(format!("error during parsing: {e}"));
                                }
                                _ => (),
                            }
                        }
                        protobuf.display(ui);
                    }
                });
            });

            ui.horizontal(|ui| {
                ui.menu_button("serial port", |ui| {
                    if let Ok(ports) = serialport::available_ports() {
                        for path in ports {
                            if ui.button(&path.port_name).clicked() {
                                match serialport::new(&path.port_name, 115200)
                                    .timeout(std::time::Duration::ZERO)
                                    .open()
                                {
                                    Ok(port) => self.serial_port = Some(port),
                                    Err(e) => {
                                        ui.label(format!("error when opening tty: {e}"));
                                        self.serial_port = None;
                                    }
                                }
                            }
                        }
                    }
                });
            });

            if let Some(port) = self.serial_port.as_mut() {
                ui.vertical(|ui| {
                    ui.label(format!(
                        "selected serial port: {}",
                        port.name().unwrap_or_default()
                    ));
                    //FIXME: add support for changing tty options.

                    if let Some(writer) = self.parsed_write_protos.as_ref()
                        && writer.show_buf
                        && ui.button("send buffer to port").clicked()
                        && let Err(e) = port.write(&writer.write_buf)
                    {
                        ui.label(format!("error while writing: {e}"));
                    }
                });
                if let Some(reader) = self.parsed_read_protos.as_mut() {
                    match port.read_to_end(&mut reader.write_buf) {
                        Err(e) if !matches!(e.kind(), std::io::ErrorKind::WouldBlock) => {
                            ui.label(format!("error during reading: {e}"));
                        }
                        _ => (),
                    }
                }
            }
        });
    }
}
