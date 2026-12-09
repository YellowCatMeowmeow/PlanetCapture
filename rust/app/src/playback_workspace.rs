use std::path::PathBuf;
use std::time::{Duration, Instant};

use eframe::egui;
use egui::{Color32, ColorImage, TextureHandle, TextureOptions};
use planetcapture_core::{AviInfo, AviReader, PixelFormat};

pub struct PlaybackWorkspace {
    path: String,
    reader: Option<AviReader>,
    info: Option<AviInfo>,
    frame_index: usize,
    texture: Option<TextureHandle>,
    frame_size: [usize; 2],
    playing: bool,
    looping: bool,
    last_advance: Instant,
    status: String,
}

impl Default for PlaybackWorkspace {
    fn default() -> Self {
        Self {
            path: String::new(),
            reader: None,
            info: None,
            frame_index: 0,
            texture: None,
            frame_size: [0, 0],
            playing: false,
            looping: true,
            last_advance: Instant::now(),
            status: "打开无压缩 AVI 开始回放".to_owned(),
        }
    }
}

impl PlaybackWorkspace {
    pub fn ui(&mut self, ui: &mut egui::Ui) {
        self.advance_playback(ui.ctx());
        ui.heading("AVI 回放");
        ui.horizontal(|ui| {
            ui.label("文件");
            ui.text_edit_singleline(&mut self.path);
            if ui.button("打开").clicked() {
                self.open(ui.ctx());
            }
            if ui.button("浏览…").clicked()
                && let Some(path) = rfd::FileDialog::new()
                    .add_filter("AVI 视频", &["avi"])
                    .pick_file()
            {
                self.path = path.display().to_string();
                self.open(ui.ctx());
            }
            if ui.button("关闭").clicked() {
                self.close();
            }
        });
        if !self.status.is_empty() {
            let color = if self.status.contains("失败") {
                Color32::LIGHT_RED
            } else {
                Color32::LIGHT_GREEN
            };
            ui.colored_label(color, &self.status);
        }
        let Some(info) = self.info.clone() else {
            return;
        };
        ui.horizontal(|ui| {
            ui.label(format!(
                "{} × {} · {:.3} fps · {:?}",
                info.width, info.height, info.frames_per_second, info.pixel_format
            ));
            ui.checkbox(&mut self.looping, "循环");
        });
        ui.horizontal(|ui| {
            if ui
                .button(if self.playing { "暂停" } else { "播放" })
                .clicked()
            {
                self.playing = !self.playing;
                self.last_advance = Instant::now();
            }
            if ui.button("上一帧").clicked() {
                self.playing = false;
                self.set_frame(ui.ctx(), self.frame_index.saturating_sub(1));
            }
            if ui.button("下一帧").clicked() {
                self.playing = false;
                self.set_frame(
                    ui.ctx(),
                    (self.frame_index + 1).min(info.frame_count.saturating_sub(1)),
                );
            }
            ui.label(format!("{} / {}", self.frame_index + 1, info.frame_count));
        });
        let mut frame_index = self.frame_index;
        if ui
            .add(
                egui::Slider::new(&mut frame_index, 0..=info.frame_count.saturating_sub(1))
                    .show_value(false),
            )
            .changed()
        {
            self.playing = false;
            self.set_frame(ui.ctx(), frame_index);
        }
        ui.separator();
        self.preview(ui);
    }

    fn open(&mut self, context: &egui::Context) {
        let path = PathBuf::from(self.path.trim());
        match AviReader::open(&path) {
            Ok(reader) => {
                self.info = Some(reader.info().clone());
                self.reader = Some(reader);
                self.frame_index = 0;
                self.texture = None;
                self.playing = false;
                self.status = format!("已打开 {}", path.display());
                self.set_frame(context, 0);
            }
            Err(error) => self.status = format!("打开 AVI 失败：{error}"),
        }
    }

    fn close(&mut self) {
        self.reader = None;
        self.info = None;
        self.texture = None;
        self.frame_size = [0, 0];
        self.playing = false;
        self.status = "AVI 已关闭".to_owned();
    }

    fn advance_playback(&mut self, context: &egui::Context) {
        if !self.playing {
            return;
        }
        let Some(info) = &self.info else {
            self.playing = false;
            return;
        };
        let period = Duration::from_secs_f64(1.0 / info.frames_per_second.max(0.1));
        if self.last_advance.elapsed() < period {
            return;
        }
        self.last_advance = Instant::now();
        let next = self.frame_index + 1;
        if next < info.frame_count {
            self.set_frame(context, next);
        } else if self.looping {
            self.set_frame(context, 0);
        } else {
            self.playing = false;
        }
        context.request_repaint_after(period);
    }

    fn set_frame(&mut self, context: &egui::Context, index: usize) {
        let Some(reader) = &mut self.reader else {
            return;
        };
        match reader.read_frame(index) {
            Ok(bytes) => {
                let Some(info) = &self.info else {
                    return;
                };
                let width = info.width as usize;
                let height = info.height as usize;
                let mut rgb = Vec::with_capacity(width * height * 3);
                match info.pixel_format {
                    PixelFormat::Mono8 | PixelFormat::Raw8 => {
                        for value in bytes {
                            rgb.extend_from_slice(&[value, value, value]);
                        }
                    }
                    PixelFormat::Bgr24 => {
                        for pixel in bytes.as_chunks::<3>().0 {
                            rgb.extend_from_slice(&[pixel[2], pixel[1], pixel[0]]);
                        }
                    }
                    _ => {
                        self.status = "当前 AVI 回放只支持 Mono8/Raw8/BGR24".to_owned();
                        return;
                    }
                }
                let image = ColorImage::from_rgb([width, height], &rgb);
                if let Some(texture) = &mut self.texture {
                    texture.set(image, TextureOptions::LINEAR);
                } else {
                    self.texture =
                        Some(context.load_texture("avi-playback", image, TextureOptions::LINEAR));
                }
                self.frame_index = index;
                self.frame_size = [width, height];
            }
            Err(error) => self.status = format!("读取 AVI 帧失败：{error}"),
        }
    }

    fn preview(&self, ui: &mut egui::Ui) {
        let Some(texture) = &self.texture else {
            ui.small("帧尚未加载");
            return;
        };
        let available = ui.available_size();
        let aspect = if self.frame_size[1] == 0 {
            1.0
        } else {
            self.frame_size[0] as f32 / self.frame_size[1] as f32
        };
        let size = egui::vec2(
            available.x.min(available.y * aspect),
            (available.x.min(available.y * aspect) / aspect).max(1.0),
        );
        ui.image((texture.id(), size));
    }
}
