use eframe::egui;
use egui::Color32;
use planetcapture_core::TelescopeProfile;

pub struct TelescopeWorkspace {
    profiles: Vec<TelescopeProfile>,
    selected_id: String,
    status: String,
    dirty: bool,
}

impl TelescopeWorkspace {
    pub fn new(profiles: Vec<TelescopeProfile>, selected_id: String) -> Self {
        let profiles = if profiles.is_empty() {
            vec![TelescopeProfile::default()]
        } else {
            profiles
        };
        let selected_id = profiles
            .iter()
            .any(|profile| profile.id == selected_id)
            .then_some(selected_id)
            .or_else(|| profiles.first().map(|profile| profile.id.clone()))
            .unwrap_or_default();
        Self {
            profiles,
            selected_id,
            status: "望远镜参数会用于目标视场、采样、解析提示和马赛克规划".to_owned(),
            dirty: false,
        }
    }

    pub fn selected_profile(&self) -> Option<&TelescopeProfile> {
        self.profiles
            .iter()
            .find(|profile| profile.id == self.selected_id)
    }

    pub fn take_dirty(&mut self) -> Option<(Vec<TelescopeProfile>, String)> {
        if !std::mem::take(&mut self.dirty) {
            return None;
        }
        Some((self.profiles.clone(), self.selected_id.clone()))
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("望远镜配置");
        ui.small("每台望远镜独立保存有效焦距与口径；赤道仪连接仍由 ASCOM 外设页管理。");
        ui.horizontal_wrapped(|ui| {
            ui.label("当前望远镜");
            let selected_name = self
                .profiles
                .iter()
                .find(|profile| profile.id == self.selected_id)
                .map_or("未选择", |profile| profile.name.as_str());
            egui::ComboBox::from_id_salt("telescope-profile-selector")
                .selected_text(selected_name)
                .width(260.0)
                .show_ui(ui, |ui| {
                    for profile in &self.profiles {
                        if ui
                            .selectable_value(
                                &mut self.selected_id,
                                profile.id.clone(),
                                format!("{} · f/{:.2}", profile.name, profile.focal_ratio()),
                            )
                            .changed()
                        {
                            self.dirty = true;
                        }
                    }
                });
            if ui.button("新建").clicked() {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |duration| duration.as_nanos());
                let profile = TelescopeProfile {
                    id: format!("telescope-{stamp:x}"),
                    name: format!("望远镜 {}", self.profiles.len() + 1),
                    ..Default::default()
                };
                self.selected_id = profile.id.clone();
                self.profiles.push(profile);
                self.dirty = true;
                self.status = "已新建望远镜配置".to_owned();
            }
            if ui
                .add_enabled(self.profiles.len() > 1, egui::Button::new("删除所选"))
                .clicked()
            {
                self.profiles
                    .retain(|profile| profile.id != self.selected_id);
                if let Some(profile) = self.profiles.first() {
                    self.selected_id = profile.id.clone();
                }
                self.dirty = true;
                self.status = "望远镜配置已删除".to_owned();
            }
        });
        ui.separator();
        if let Some(index) = self
            .profiles
            .iter()
            .position(|profile| profile.id == self.selected_id)
        {
            let mut changed = false;
            let profile = &mut self.profiles[index];
            egui::Grid::new("telescope-profile-fields")
                .num_columns(2)
                .spacing([12.0, 6.0])
                .show(ui, |ui| {
                    ui.label("名称");
                    changed |= ui.text_edit_singleline(&mut profile.name).changed();
                    ui.end_row();
                    ui.label("有效焦距 mm");
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut profile.focal_length_millimeters)
                                .range(1.0..=100_000.0)
                                .speed(1.0),
                        )
                        .changed();
                    ui.end_row();
                    ui.label("有效口径 mm");
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut profile.aperture_millimeters)
                                .range(1.0..=10_000.0)
                                .speed(1.0),
                        )
                        .changed();
                    ui.end_row();
                    ui.label("焦比");
                    ui.monospace(format!("f/{:.3}", profile.focal_ratio()));
                    ui.end_row();
                });
            if changed {
                self.dirty = true;
                match profile.validate() {
                    Ok(()) => self.status = "参数有效，已标记为待保存".to_owned(),
                    Err(error) => {
                        self.status = format!("参数无效：{error}");
                    }
                }
            }
        }
        let invalid = self
            .profiles
            .iter()
            .filter_map(|profile| profile.validate().err())
            .collect::<Vec<_>>();
        let color = if invalid.is_empty() {
            Color32::LIGHT_GREEN
        } else {
            Color32::LIGHT_RED
        };
        ui.colored_label(color, &self.status);
        if !invalid.is_empty() {
            for error in invalid {
                ui.colored_label(Color32::LIGHT_RED, error);
            }
        }
    }
}
