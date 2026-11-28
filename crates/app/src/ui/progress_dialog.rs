use crate::ui::download_table::format_bytes;
use egui::{Color32, Context, Pos2, ProgressBar, Rect, Shape, Stroke, Ui, Vec2, Window};
use idm_core::models::DownloadProgressSnapshot;
use std::collections::VecDeque;

pub const SPEED_HISTORY_CAP: usize = 60;

#[derive(Default)]
pub struct ProgressDialog {
    pub open: bool,
}

impl ProgressDialog {
    pub fn new() -> Self {
        Self { open: false }
    }

    pub fn show(&mut self, ctx: &Context, snapshot: &DownloadProgressSnapshot, history_mbs: &VecDeque<f32>) {
        if !self.open {
            return;
        }
        let mut is_open = self.open;
        Window::new(format!("Segment Telemetry ({})", snapshot.id))
            .open(&mut is_open)
            .resizable(true)
            .default_width(460.0)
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
                render_speed_sparkline(ui, history_mbs, 64.0);
                ui.separator();
                ui.strong("Dynamic Segment Workers:");
                egui::ScrollArea::vertical()
                    .max_height(240.0)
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

pub fn render_speed_sparkline(ui: &mut Ui, samples_mbs: &VecDeque<f32>, height: f32) {
    let current = samples_mbs.back().copied().unwrap_or(0.0);
    let peak = samples_mbs.iter().copied().fold(0.0_f32, f32::max);
    let max_y = peak.max(0.5) * 1.15;

    ui.horizontal(|ui| {
        ui.strong("Real-Time Throughput (60s):");
        ui.label(format!("Current: {current:.2} MB/s"));
        ui.separator();
        ui.label(format!("Peak: {peak:.2} MB/s"));
    });

    let desired = Vec2::new(ui.available_width().max(200.0), height);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let painter = ui.painter_at(rect);
    painter.rect_filled(rect, 4.0, Color32::from_rgb(20, 22, 28));
    painter.rect_stroke(rect, 4.0, Stroke::new(1.0_f32, Color32::from_rgb(55, 60, 72)));

    if samples_mbs.is_empty() {
        return;
    }

    let step_x = rect.width() / ((SPEED_HISTORY_CAP.saturating_sub(1)).max(1) as f32);
    let start_idx = SPEED_HISTORY_CAP.saturating_sub(samples_mbs.len());
    let mut pts = Vec::with_capacity(samples_mbs.len());

    for (i, &val) in samples_mbs.iter().enumerate() {
        let slot = start_idx + i;
        let x = rect.left() + (slot as f32) * step_x;
        let norm = (val / max_y).clamp(0.0, 1.0);
        let y = rect.bottom() - 2.0 - norm * (rect.height() - 4.0);
        pts.push(Pos2::new(x, y));
    }

    draw_sparkline_fill(&painter, rect, &pts);
    if pts.len() >= 2 {
        painter.add(Shape::line(pts, Stroke::new(1.8_f32, Color32::from_rgb(59, 130, 246))));
    }
}

fn draw_sparkline_fill(painter: &egui::Painter, rect: Rect, pts: &[Pos2]) {
    let fill_color = Color32::from_rgba_unmultiplied(37, 99, 235, 50);
    for pair in pts.windows(2) {
        let p0 = pair[0];
        let p1 = pair[1];
        let poly = vec![
            p0,
            p1,
            Pos2::new(p1.x, rect.bottom() - 1.0),
            Pos2::new(p0.x, rect.bottom() - 1.0),
        ];
        painter.add(Shape::convex_polygon(poly, fill_color, Stroke::NONE));
    }
}
