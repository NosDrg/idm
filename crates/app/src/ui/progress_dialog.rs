use crate::ui::download_table::format_bytes;
use egui::{Context, ProgressBar, Window};
use idm_core::models::DownloadProgressSnapshot;

#[derive(Default)]
pub struct ProgressDialog {
    pub open: bool,
}

impl ProgressDialog {
    pub fn new() -> Self {
        Self { open: false }
    }

    pub fn show(&mut self, ctx: &Context, snapshot: &DownloadProgressSnapshot) {
        if !self.open {
            return;
        }
        let mut is_open = self.open;
        Window::new(format!("Segment Telemetry ({})", snapshot.id))
            .open(&mut is_open)
            .resizable(true)
            .default_width(440.0)
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(format!("Status: {:?}", snapshot.status));
                    ui.separator();
                    ui.label(format!("Downloaded: {}", format_bytes(snapshot.downloaded_bytes)));
                    if let Some(total) = snapshot.total_bytes {
                        ui.label(format!("/ {}", format_bytes(total)));
                    }
                });
                ui.separator();
                ui.strong("Dynamic Segment Workers:");
                egui::ScrollArea::vertical()
                    .max_height(260.0)
                    .show(ui, |ui| {
                        for seg in &snapshot.segments {
                            let span = if seg.end_byte >= seg.start_byte {
                                (seg.end_byte - seg.start_byte + 1).max(1)
                            } else {
                                1
                            };
                            let frac = (seg.downloaded_bytes as f32 / span as f32).clamp(0.0, 1.0);
                            ui.horizontal(|ui| {
                                ui.label(format!("#{:02}", seg.id));
                                ui.add(
                                    ProgressBar::new(frac).text(format!(
                                        "{} / {}",
                                        format_bytes(seg.downloaded_bytes),
                                        format_bytes(span)
                                    )),
                                );
                            });
                        }
                    });
            });
        self.open = is_open;
    }
}
