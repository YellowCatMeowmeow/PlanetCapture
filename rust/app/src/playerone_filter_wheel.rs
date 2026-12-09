use eframe::egui;
use planetcapture_core::{
    PlayerOneFilterSlot, PlayerOneFilterWheel, PlayerOneFilterWheelInfo, PlayerOneWheelState,
};
use std::time::{Duration, Instant};

pub struct PlayerOneFilterWheelPanel {
    available: Vec<PlayerOneFilterWheelInfo>,
    selected_id: String,
    wheel: Option<PlayerOneFilterWheel>,
    slots: Vec<PlayerOneFilterSlot>,
    alias_edits: Vec<String>,
    focus_edits: Vec<i32>,
    target_position: i32,
    one_way_edit: bool,
    custom_name_edit: String,
    status: String,
    last_refresh: Instant,
}

impl Default for PlayerOneFilterWheelPanel {
    fn default() -> Self {
        Self {
            available: Vec::new(),
            selected_id: String::new(),
            wheel: None,
            slots: Vec::new(),
            alias_edits: Vec::new(),
            focus_edits: Vec::new(),
            target_position: 0,
            one_way_edit: false,
            custom_name_edit: String::new(),
            status: "点击“检测滤镜轮”加载 PlayerOnePW SDK。".to_owned(),
            last_refresh: Instant::now(),
        }
    }
}

impl PlayerOneFilterWheelPanel {
    pub fn metadata_filter_name(&self) -> Option<String> {
        let wheel = self.wheel.as_ref()?;
        let position = wheel.current_position().max(0) as usize;
        self.slots
            .iter()
            .find(|slot| slot.position == position)
            .map(|slot| {
                if slot.alias.is_empty() {
                    format!("Filter {}", position + 1)
                } else {
                    slot.alias.clone()
                }
            })
            .or_else(|| Some(format!("Filter {}", position + 1)))
    }

    pub fn tick(&mut self, context: &egui::Context) {
        let Some(wheel) = self.wheel.as_mut() else {
            return;
        };
        if self.last_refresh.elapsed() < Duration::from_millis(250) {
            return;
        }
        self.last_refresh = Instant::now();
        match wheel.refresh() {
            Ok(()) => {
                if wheel.state() == PlayerOneWheelState::Idle {
                    let count = wheel.info().map_or(0, |info| info.position_count as i32);
                    for slot in &self.slots {
                        if slot.position == wheel.current_position() as usize {
                            let name = filter_label(slot);
                            self.status = format!(
                                "滤镜轮位置 {}/{}：{}",
                                wheel.current_position() + 1,
                                count,
                                name
                            );
                            break;
                        }
                    }
                } else if wheel.state() == PlayerOneWheelState::Moving {
                    context.request_repaint_after(Duration::from_millis(100));
                }
            }
            Err(error) => self.status = format!("滤镜轮状态读取失败：{error}"),
        }
    }

    pub fn ui(&mut self, ui: &mut egui::Ui) {
        ui.heading("头号玩家滤镜轮");
        ui.small("Player One Phoenix Filter Wheel SDK V1.2.3");
        ui.add_space(6.0);

        if ui
            .add_enabled(self.wheel.is_none(), egui::Button::new("检测滤镜轮"))
            .clicked()
        {
            self.detect();
        }
        ui.horizontal(|ui| {
            ui.label("设备");
            let selected_text = self
                .available
                .iter()
                .find(|wheel| wheel.id == self.selected_id)
                .map_or("未选择", |wheel| wheel.name.as_str());
            egui::ComboBox::from_id_salt("playerone-wheel-device")
                .selected_text(selected_text)
                .show_ui(ui, |ui| {
                    for wheel in &self.available {
                        ui.selectable_value(
                            &mut self.selected_id,
                            wheel.id.clone(),
                            format!("{} · {}", wheel.name, wheel.position_count),
                        );
                    }
                });
            if self.wheel.is_some() {
                if ui.button("断开").clicked() {
                    self.disconnect();
                }
            } else if ui
                .add_enabled(!self.selected_id.is_empty(), egui::Button::new("连接"))
                .clicked()
            {
                self.connect();
            }
        });

        status_label(ui, &self.status);
        let Some((info, state, current_position)) = self.wheel.as_ref().and_then(|wheel| {
            wheel
                .info()
                .map(|info| (info, wheel.state(), wheel.current_position()))
        }) else {
            ui.add_space(8.0);
            ui.label("连接后可移动滤镜、编辑滤镜名称和设置焦点偏移。");
            return;
        };
        ui.separator();
        egui::Grid::new("playerone-wheel-status")
            .num_columns(2)
            .spacing([16.0, 5.0])
            .show(ui, |ui| {
                ui.label("设备");
                ui.label(&info.name);
                ui.end_row();
                ui.label("序列号");
                ui.label(if info.serial_number.is_empty() {
                    "未报告"
                } else {
                    info.serial_number.as_str()
                });
                ui.end_row();
                ui.label("容量");
                ui.label(format!("{} 位", info.position_count));
                ui.end_row();
                ui.label("状态");
                ui.label(match state {
                    PlayerOneWheelState::Closed => "已关闭",
                    PlayerOneWheelState::Idle => "空闲",
                    PlayerOneWheelState::Moving => "移动中",
                    PlayerOneWheelState::Unknown => "未知",
                });
                ui.end_row();
                ui.label("当前位置");
                ui.label(format!("{}/{}", current_position + 1, info.position_count));
                ui.end_row();
            });

        ui.add_space(8.0);
        ui.label("滤镜位置");
        let mut requested_move = None;
        ui.horizontal_wrapped(|ui| {
            for slot in &self.slots {
                let selected = current_position == slot.position as i32;
                let text = format!(
                    "{}. {}",
                    slot.position + 1,
                    if slot.alias.is_empty() {
                        "未命名"
                    } else {
                        slot.alias.as_str()
                    }
                );
                if ui
                    .add_enabled(
                        state != PlayerOneWheelState::Moving,
                        egui::Button::new(text).selected(selected),
                    )
                    .clicked()
                {
                    requested_move = Some(slot.position as i32);
                }
            }
        });
        if let Some(position) = requested_move {
            self.move_to(position);
        }
        ui.horizontal(|ui| {
            ui.label("手动位置");
            ui.add(
                egui::DragValue::new(&mut self.target_position)
                    .range(0..=(info.position_count as i32).saturating_sub(1)),
            );
            if ui
                .add_enabled(
                    state != PlayerOneWheelState::Moving,
                    egui::Button::new("移动"),
                )
                .clicked()
            {
                self.move_to(self.target_position);
            }
            if ui
                .add_enabled(
                    state != PlayerOneWheelState::Moving,
                    egui::Button::new("复位"),
                )
                .clicked()
            {
                self.reset();
            }
        });

        ui.separator();
        ui.horizontal(|ui| {
            ui.checkbox(&mut self.one_way_edit, "单向旋转");
            if ui.button("应用旋转方式").clicked() {
                self.apply_one_way();
            }
        });
        ui.horizontal(|ui| {
            ui.label("自定义名称");
            ui.add(
                egui::TextEdit::singleline(&mut self.custom_name_edit)
                    .char_limit(23)
                    .desired_width(180.0),
            );
            if ui.button("写入滤镜轮").clicked() {
                self.apply_custom_name();
            }
        });

        ui.separator();
        ui.collapsing("滤镜名称与焦点偏移", |ui| {
            let mut requested_save = None;
            egui::Grid::new("playerone-wheel-filter-editor")
                .num_columns(4)
                .striped(true)
                .spacing([10.0, 5.0])
                .show(ui, |ui| {
                    ui.strong("位置");
                    ui.strong("名称");
                    ui.strong("焦点偏移");
                    ui.strong("");
                    ui.end_row();
                    for index in 0..self.slots.len() {
                        ui.label(format!("#{}", index + 1));
                        ui.add(
                            egui::TextEdit::singleline(&mut self.alias_edits[index])
                                .char_limit(23)
                                .desired_width(150.0),
                        );
                        ui.add(egui::DragValue::new(&mut self.focus_edits[index]));
                        if ui.button("保存").clicked() {
                            requested_save = Some(index);
                        }
                        ui.end_row();
                    }
                });
            if let Some(index) = requested_save {
                self.save_filter_slot(index);
            }
            if ui.button("重新读取滤镜配置").clicked() {
                self.reload_slots();
            }
        });
    }

    fn detect(&mut self) {
        match PlayerOneFilterWheel::available_wheels() {
            Ok(wheels) => {
                self.available = wheels;
                if !self
                    .available
                    .iter()
                    .any(|wheel| wheel.id == self.selected_id)
                {
                    self.selected_id = self
                        .available
                        .first()
                        .map_or_else(String::new, |wheel| wheel.id.clone());
                }
                self.status = if self.available.is_empty() {
                    "未发现 Player One 滤镜轮".to_owned()
                } else {
                    format!("发现 {} 台 Player One 滤镜轮", self.available.len())
                };
            }
            Err(error) => self.status = format!("滤镜轮检测失败：{error}"),
        }
    }

    fn connect(&mut self) {
        let selected = self.selected_id.clone();
        let result = PlayerOneFilterWheel::detect().and_then(|mut wheel| {
            wheel.connect(&selected)?;
            Ok(wheel)
        });
        match result {
            Ok(wheel) => {
                self.target_position = wheel.current_position();
                self.one_way_edit = wheel.one_way();
                self.custom_name_edit = wheel.custom_name().to_owned();
                self.wheel = Some(wheel);
                self.reload_slots();
                self.status = "Player One 滤镜轮已连接".to_owned();
            }
            Err(error) => self.status = format!("滤镜轮连接失败：{error}"),
        }
    }

    fn disconnect(&mut self) {
        self.wheel = None;
        self.slots.clear();
        self.alias_edits.clear();
        self.focus_edits.clear();
        self.status = "Player One 滤镜轮已断开".to_owned();
    }

    fn reload_slots(&mut self) {
        let Some(wheel) = self.wheel.as_ref() else {
            return;
        };
        match wheel.filter_slots() {
            Ok(slots) => {
                self.alias_edits = slots.iter().map(|slot| slot.alias.clone()).collect();
                self.focus_edits = slots.iter().map(|slot| slot.focus_offset).collect();
                self.slots = slots;
            }
            Err(error) => self.status = format!("读取滤镜配置失败：{error}"),
        }
    }

    fn move_to(&mut self, position: i32) {
        let Some(wheel) = self.wheel.as_mut() else {
            return;
        };
        match wheel.move_to(position) {
            Ok(()) => {
                self.target_position = position;
                self.status = format!("滤镜轮正在移动到位置 {}", position + 1);
            }
            Err(error) => self.status = format!("滤镜轮移动失败：{error}"),
        }
    }

    fn reset(&mut self) {
        let Some(wheel) = self.wheel.as_mut() else {
            return;
        };
        match wheel.reset() {
            Ok(()) => self.status = "滤镜轮复位完成".to_owned(),
            Err(error) => self.status = format!("滤镜轮复位失败：{error}"),
        }
    }

    fn apply_one_way(&mut self) {
        let Some(wheel) = self.wheel.as_mut() else {
            return;
        };
        match wheel.set_one_way(self.one_way_edit) {
            Ok(()) => self.status = "滤镜轮旋转方式已保存".to_owned(),
            Err(error) => self.status = format!("设置旋转方式失败：{error}"),
        }
    }

    fn apply_custom_name(&mut self) {
        let requested = self.custom_name_edit.clone();
        let Some(wheel) = self.wheel.as_mut() else {
            return;
        };
        match wheel.set_custom_name(&requested) {
            Ok(()) => self.status = "滤镜轮自定义名称已保存".to_owned(),
            Err(error) => self.status = format!("设置自定义名称失败：{error}"),
        }
    }

    fn save_filter_slot(&mut self, index: usize) {
        let Some(wheel) = self.wheel.as_ref() else {
            return;
        };
        let Some(slot) = self.slots.get(index) else {
            return;
        };
        let alias = self.alias_edits[index].as_str();
        let focus_offset = self.focus_edits[index];
        if let Err(error) = wheel.set_alias(slot.position, alias) {
            self.status = format!("保存滤镜名称失败：{error}");
            return;
        }
        if let Err(error) = wheel.set_focus_offset(slot.position, focus_offset) {
            self.status = format!("保存焦点偏移失败：{error}");
            return;
        }
        self.status = format!("滤镜位置 {} 配置已保存", slot.position + 1);
        self.reload_slots();
    }
}

fn filter_label(slot: &PlayerOneFilterSlot) -> &str {
    if slot.alias.is_empty() {
        "未命名"
    } else {
        slot.alias.as_str()
    }
}

fn status_label(ui: &mut egui::Ui, status: &str) {
    if status.is_empty() {
        return;
    }
    let color = if status.contains("失败") || status.contains("无法") {
        egui::Color32::LIGHT_RED
    } else if status.contains("正在") {
        egui::Color32::from_rgb(104, 164, 255)
    } else {
        egui::Color32::LIGHT_GREEN
    };
    ui.colored_label(color, status);
}
