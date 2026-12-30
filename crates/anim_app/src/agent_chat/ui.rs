use super::*;
use crate::lang::{num_box, slider_widget, sticky_combo};
use anim_core::tools::{invocation_risk, ToolRisk};
use egui::{Response, TextEdit, Ui};

#[derive(Default)]
pub enum Intent {
    #[default]
    None,
    Submit,
    Flip,
    Collapse,
}

fn button(ui: &mut Ui, label: &str, tip: &str) -> bool {
    ui.button(label)
        .on_hover_text(tip)
        .on_disabled_hover_text(t(
            "진행 중인 요청을 먼저 끝내세요.",
            "Finish the current request first.",
        ))
        .clicked()
}
fn field(r: Response, tip: &str) -> Response {
    r.on_hover_text(tip).on_disabled_hover_text(t(
        "요청이 끝나면 연결 설정을 바꿀 수 있습니다.",
        "Connection settings unlock after this request.",
    ))
}
fn title(p: Permission) -> &'static str {
    match p {
        Permission::Auto => t("자동", "Auto"),
        Permission::AllowAll => t("모두 허가", "Allow all"),
        Permission::Manual => t("수동", "Manual"),
    }
}
fn scope(p: Permission) -> &'static str {
    match p {
        Permission::Auto => t(
            "조회와 되돌릴 수 있는 편집은 바로 합니다. 삭제와 파일 작업은 매번 묻습니다.",
            "Read and edit directly. Ask before deletion or file access.",
        ),
        Permission::Manual => t(
            "조회까지 한 번씩 확인합니다.",
            "Ask before every tool, including reads.",
        ),
        Permission::AllowAll => t(
            "삭제와 지정한 파일 변경도 다시 묻지 않습니다.",
            "Allow deletion and changes to selected files without prompting.",
        ),
    }
}
impl Chat {
    fn consent_tip(&self, summary: &str) -> String {
        let p = &self.profiles[self.provider as usize];
        let source = if self.provider.cli() {
            self.provider.title()
        } else {
            p.base.trim()
        };
        let tip = t(
            "도구 결과도 전송됩니다. 비용이 발생할 수 있습니다.",
            "Tool results are also sent. Charges may apply.",
        );
        format!("{source}\n{tip}\n{summary}")
            .trim_start()
            .to_owned()
    }
    fn configuration(&mut self, ui: &mut Ui) {
        let old = self.provider;
        let pick = sticky_combo("chat_provider", old.title(), 160.).show_ui(ui, |ui| {
            for p in Provider::ALL {
                field(
                    ui.selectable_value(&mut self.provider, p, p.title()),
                    if p.cli() {
                        t(
                            "이 PC에 로그인한 명령줄 프로그램을 사용합니다.",
                            "Use the signed-in local command line program.",
                        )
                    } else {
                        t("선택한 서버로 질문을 보냅니다.", "Send to this server.")
                    },
                );
            }
        });
        field(
            pick.response,
            t(
                "질문을 처리할 프로그램이나 서버를 고릅니다.",
                "Choose the program or server that answers.",
            ),
        );
        if old != self.provider {
            self.clear();
            self.error.clear()
        }
        let p = self.provider;
        let profile = &mut self.profiles[p as usize];
        ui.label(t("모델 이름", "Model ID"));
        if field(
            ui.add(TextEdit::singleline(&mut profile.model).desired_width(f32::INFINITY)),
            t(
                "서버가 제공하는 모델 이름을 입력하세요. CLI는 비워도 됩니다.",
                "Enter a model ID. Optional for CLI.",
            ),
        )
        .changed()
        {
            self.consent = false
        }
        if p.cli() {
            ui.label(t("로컬 로그인으로 실행합니다. 실행 중 이 창의 다른 자동화 연결은 잠시 막힙니다. CLI 자체의 파일 접근과 기록은 별도입니다.","Uses local sign-in. Other automation is paused for this window. The CLI has its own file access and retention."));
        } else {
            if matches!(p, Provider::OpenAI | Provider::Local) {
                ui.label(t("서버 주소", "Server address"));
                if field(
                    ui.add(TextEdit::singleline(&mut profile.base).desired_width(f32::INFINITY)),
                    t(
                        "끝에 /v1까지 입력하세요. 로컬 서버는 이 PC에서만 연결합니다.",
                        "Enter the base through /v1. Local connections use only this PC.",
                    ),
                )
                .changed()
                {
                    self.consent = false;
                    profile.key.clear();
                    profile.save = false;
                    profile.env = false;
                    self.history.clear()
                }
            } else {
                ui.small(&profile.base);
            }
            if field(
                ui.checkbox(
                    &mut profile.env,
                    format!(
                        "{} ({})",
                        t("환경변수 사용", "Use environment variable"),
                        p.env()
                    ),
                ),
                t(
                    "이 프로그램이 시작될 때 전달된 키를 사용합니다.",
                    "Use the key from the application environment.",
                ),
            )
            .changed()
            {
                profile.key.clear();
                self.consent = false;
            }
            if !profile.env {
                ui.label(if p == Provider::Local {
                    t("API 키 (선택)", "API key (optional)")
                } else {
                    t("API 키", "API key")
                });
                field(
                    ui.add(
                        TextEdit::singleline(&mut profile.key)
                            .password(true)
                            .desired_width(f32::INFINITY),
                    ),
                    t(
                        "키는 가려서 표시하며 기본으로 메모리에만 둡니다.",
                        "Masked. Held in memory by default.",
                    ),
                );
                field(
                    ui.checkbox(
                        &mut profile.save,
                        t(
                            "이 PC에 안전하게 저장 (Windows DPAPI)",
                            "Save securely on this PC (Windows DPAPI)",
                        ),
                    ),
                    t(
                        "체크 후 저장을 누르면 현재 Windows 계정으로 키를 보호합니다.",
                        "Check and press Save to protect the key for your Windows account.",
                    ),
                );
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            profile.save && !profile.key.is_empty(),
                            egui::Button::new(t("키 저장", "Save key")),
                        )
                        .on_hover_text(t(
                            "이 서버 주소에 사용할 키를 암호화해 저장합니다.",
                            "Encrypt the key for this address.",
                        ))
                        .on_disabled_hover_text(t(
                            "키를 입력하고 이 PC에 저장을 선택하세요.",
                            "Enter a key and select secure storage.",
                        ))
                        .clicked()
                    {
                        self.error = if secrets::store(p, &profile.base, &profile.key).is_some() {
                            t("키를 저장했습니다.", "Key saved.")
                        } else {
                            t("키를 저장하지 못했습니다.", "Could not save the key.")
                        }
                        .into()
                    }
                    if button(
                        ui,
                        t("키 불러오기", "Load key"),
                        t(
                            "이 서버용으로 저장한 키를 읽습니다.",
                            "Read the saved key for this server.",
                        ),
                    ) {
                        if let Some(key) = secrets::load(p, &profile.base) {
                            profile.key = key;
                            profile.save = true;
                            self.error.clear()
                        } else {
                            self.error = t("저장한 키를 확인하세요.", "Check the saved key.").into()
                        }
                    }
                    if button(
                        ui,
                        t("키 삭제", "Delete key"),
                        t(
                            "메모리와 이 PC에서 이 연결의 키를 지웁니다.",
                            "Remove this key from memory and disk.",
                        ),
                    ) {
                        profile.key.clear();
                        profile.save = false;
                        self.error = if secrets::delete(p).is_some() {
                            t("키를 지웠습니다.", "Key cleared.")
                        } else {
                            t(
                                "저장된 키를 지우지 못했습니다.",
                                "Could not remove the saved key.",
                            )
                        }
                        .into()
                    }
                });
            }
            let tip = t(
                "한 번의 응답을 기다릴 최대 시간을 정합니다.",
                "Set how long to wait for a response.",
            );
            ui.horizontal_wrapped(|ui| {
                ui.label(t("대기", "Wait")).on_hover_text(tip);
                ui.spacing_mut().slider_width = 80.;
                field(
                    ui.add(
                        slider_widget(
                            &mut self.timeout,
                            10.0..=300.,
                            egui::SliderClamping::Edits,
                            Some(0),
                            false,
                        )
                        .show_value(false),
                    ),
                    tip,
                );
                field(num_box(ui, &mut self.timeout, 10.0..=300.), tip);
                ui.label(t("초", "s"));
            });
        }
        if button(
            ui,
            t("CLI 감지/점검", "Detect CLI"),
            t(
                "이 PC의 Codex와 Claude 설치 경로와 버전만 확인합니다. 질문은 보내지 않습니다.",
                "Check local Codex and Claude versions and paths without sending a prompt.",
            ),
        ) {
            self.probe = Some(cli::probe());
            self.probe_result = t("확인 중", "Checking").into()
        }
        if let Some(rx) = &self.probe {
            if let Ok(s) = rx.try_recv() {
                self.probe_result = s;
                self.probe = None
            }
            ui.ctx().request_repaint_after(Duration::from_millis(150));
        }
        if !self.probe_result.is_empty() {
            ui.add(egui::Label::new(&self.probe_result).wrap());
        }
    }
    pub fn draw(&mut self, ui: &mut Ui, summary: &str) -> Intent {
        let mut intent = Intent::None;
        let active = self.run.is_some();
        ui.horizontal_wrapped(|ui| {
            ui.heading(t("에이전트 채팅", "Agent chat"));
            if button(
                ui,
                "↔",
                t(
                    "채팅을 반대쪽으로 옮깁니다.",
                    "Move chat to the other side.",
                ),
            ) {
                intent = Intent::Flip
            }
            if button(
                ui,
                t("접기", "Collapse"),
                t(
                    "채팅을 접어 화면을 넓힙니다. 요청은 계속됩니다.",
                    "Collapse chat. Requests continue.",
                ),
            ) {
                intent = Intent::Collapse
            }
        });
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !active,
                    egui::Button::new(format!("{} ▾", self.provider.title())),
                )
                .on_hover_text(t(
                    "연결할 서버와 모델, 키를 설정합니다.",
                    "Set the provider, model and key.",
                ))
                .on_disabled_hover_text(t(
                    "요청이 끝난 뒤 연결을 변경하세요.",
                    "Finish this request before changing the connection.",
                ))
                .clicked()
            {
                self.settings = !self.settings
            }
            if !active {
                let r = sticky_combo("chat_permission", title(self.permission), 95.).show_ui(
                    ui,
                    |ui| {
                        for p in [Permission::Auto, Permission::Manual, Permission::AllowAll] {
                            if ui
                                .selectable_label(p == self.permission, title(p))
                                .on_hover_text(scope(p))
                                .clicked()
                            {
                                self.warning = p == Permission::AllowAll && p != self.permission;
                                if !self.warning {
                                    self.permission = p
                                }
                            }
                        }
                    },
                );
                r.response.on_hover_text(scope(self.permission));
            } else {
                ui.label(title(self.permission))
                    .on_hover_text(scope(self.permission));
            }
            if button(
                ui,
                t("비우기", "Clear"),
                t(
                    "요청을 멈추고 대화와 파일 선택을 지웁니다.",
                    "Stop and clear conversation and file selections.",
                ),
            ) {
                self.clear()
            }
        });
        if self.warning {
            ui.colored_label(ui.visuals().warn_fg_color, scope(Permission::AllowAll));
            ui.horizontal_wrapped(|ui| {
                if button(
                    ui,
                    t("위험을 이해하고 허가", "Accept risk"),
                    t(
                        "이 창에서 삭제도 허가합니다. 제작 검사는 계속 적용됩니다.",
                        "Allow deletion for this window. Production checks remain mandatory.",
                    ),
                ) {
                    self.permission = Permission::AllowAll;
                    self.warning = false
                }
                if button(
                    ui,
                    t("취소", "Cancel"),
                    t("지금 권한을 유지합니다.", "Keep the current permission."),
                ) {
                    self.warning = false
                }
            });
        }
        if active {
            let status = self.run.as_ref().unwrap().status;
            ui.horizontal_wrapped(|ui|{
                ui.label(status);
                if button(ui,t("중지","Stop"),t("승인 대기와 다음 호출을 취소합니다. 이미 끝난 편집은 되돌리기로 취소하세요.","Cancel pending calls. Use Undo for completed edits.")){self.cancel()}
            });
        }
        if !self.error.is_empty() {
            ui.add(egui::Label::new(&self.error).wrap());
        }
        if self.settings && !active {
            egui::ScrollArea::vertical()
                .id_salt("chat_settings")
                .show(ui, |ui| {
                    self.configuration(ui);
                    if button(
                        ui,
                        t("설정 닫기", "Close settings"),
                        t(
                            "입력한 연결로 대화 화면에 돌아갑니다.",
                            "Return to chat with these settings.",
                        ),
                    ) {
                        self.settings = false
                    }
                });
            return intent;
        }
        if let Some(r) = &mut self.run {
            if let Some(call) = &r.pending {
                let seconds = call
                    .expires
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                let level = match invocation_risk(&call.name, &call.args) {
                    Some(ToolRisk::ReadOnly) => t("조회", "Read"),
                    Some(ToolRisk::Mutate) => t("편집", "Edit"),
                    _ => t(
                        "삭제·외부 접근 또는 미분류",
                        "Deletion, external access or unknown",
                    ),
                };
                ui.strong(format!(
                    "{level} · {} · {seconds}{}",
                    call.name,
                    t("초", "s")
                ));
                ui.small(t(
                    "파일 변경은 되돌릴 수 없습니다.",
                    "File changes cannot be undone.",
                ));
                egui::ScrollArea::vertical()
                    .id_salt("review_call")
                    .max_height((ui.available_height() - 46.).max(40.))
                    .show(ui, |ui| {
                        if let Some(desc) = anim_core::tools::definition(&call.name)
                            .and_then(|tool| tool["description"].as_str())
                        {
                            let short: String = t(
                                desc,
                                "Check the tool and its arguments before allowing this request.",
                            )
                            .chars()
                            .take(180)
                            .collect();
                            ui.add(egui::Label::new(short).wrap());
                        } else {
                            ui.label(t(
                                "사용할 수 있는 기능을 검색합니다.",
                                "Search for available tools.",
                            ));
                        }
                        ui.add(egui::Label::new(summary).wrap());
                        for file in &call.files {
                            let p = &file.path;
                            let label = if file.existed {
                                t("기존 경로 · 쓰기 시 덮어씀", "Exists · writes overwrite")
                            } else {
                                t("새 경로", "New path")
                            };
                            ui.add(egui::Label::new(format!("{label}\n{}", p.display())).wrap());
                        }
                        ui.add(
                            egui::Label::new(
                                serde_json::to_string_pretty(&call.args).unwrap_or_default(),
                            )
                            .wrap(),
                        );
                    });
                ui.horizontal_wrapped(|ui| {
                    if button(
                        ui,
                        t("거절", "Deny"),
                        t("이 요청을 실행하지 않습니다.", "Skip this call."),
                    ) {
                        if let Some(p) = r.pending.take() {
                            p.reject()
                        }
                    }
                    if button(
                        ui,
                        t("이번만 허용", "Allow once"),
                        t(
                            "표시된 내용으로 한 번 실행합니다.",
                            "Run once with the shown arguments.",
                        ),
                    ) {
                        r.approved = true
                    }
                });
                return intent;
            }
        }
        let bottom = (ui.available_height() * 0.55).clamp(100., 235.);
        egui::ScrollArea::vertical()
            .id_salt("messages")
            .stick_to_bottom(true)
            .max_height((ui.available_height() - bottom).max(50.))
            .show(ui, |ui| {
                if self.log.is_empty() {
                    ui.label(t(
                        "위에서 연결을 설정한 뒤 현재 클립에 관해 물어보세요.",
                        "Choose a connection above and ask about the active clip.",
                    ));
                }
                for s in &self.log {
                    ui.add(egui::Label::new(s).wrap());
                    ui.separator();
                }
            });
        if active {
            return intent;
        }
        ui.separator();
        ui.checkbox(
            &mut self.consent,
            t(
                "질문·대화·장면 요약 전송 동의",
                "Share prompt, chat and scene summary",
            ),
        )
        .on_hover_text(self.consent_tip(summary));
        let mut composing = self.ime;
        ui.input(|i| {
            for e in &i.events {
                if let egui::Event::Ime(ime) = e {
                    composing = true;
                    self.ime = matches!(ime,egui::ImeEvent::Preedit{text,..} if !text.is_empty())
                }
            }
        });
        // Consume Ctrl+Enter before TextEdit can treat it as a line break.
        let id = egui::Id::unique("agent_chat_prompt");
        let send = !composing
            && ui.memory(|m| m.has_focus(id))
            && ui.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Enter));
        ui.add(
            TextEdit::multiline(&mut self.input)
                .id(id)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .char_limit(16384)
                .hint_text(t("질문 입력", "Ask a question")),
        )
        .on_hover_text(t(
            "Ctrl+Enter로 보냅니다. Enter로 줄을 바꿉니다.",
            "Ctrl+Enter sends. Enter adds a line.",
        ));
        let can = self.consent && !self.input.trim().is_empty() && !composing && !self.warning;
        if can && send {
            intent = Intent::Submit
        }
        ui.horizontal_wrapped(|ui|{
            for folder in [false,true]{
                if button(ui,if folder{t("폴더","Folder")}else{t("파일","File")},t("선택한 경로를 질문에 넣습니다. 모두 허가에서는 이 범위의 파일도 바꿀 수 있습니다.","Insert a path. Allow all permits writes in this selection.")){
                    let dialog=rfd::FileDialog::new();
                    if let Some(p)=if folder{dialog.pick_folder()}else{dialog.pick_file()}{
                        if paths::safe(&p){self.input.push_str(&format!(" \"{}\" ",p.display()));self.grants.push(p);self.consent=false}
                        else{self.error=t("직접 접근 가능한 로컬 경로를 고르세요.","Choose a local path without links.").into()}
                    }
                }
            }
            if ui.add_enabled(can,egui::Button::new(t("보내기","Send"))).on_hover_text(t("현재 작업실 요약과 질문을 보냅니다.","Send the room summary and question.")).on_disabled_hover_text(t("질문 입력과 전송 동의, 권한 선택을 마치세요.","Finish the question, consent and permission selection.")).clicked(){intent=Intent::Submit}
        });
        intent
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ctrl_enter_waits_for_ime_and_does_not_insert_a_newline() {
        for composing in [true, false] {
            let ctx = egui::Context::default();
            let mut chat = Chat::new();
            chat.input = "질문".into();
            chat.consent = true;
            let mut events = vec![];
            if composing {
                events.push(egui::Event::Ime(egui::ImeEvent::Preedit {
                    text: "한".into(),
                    active_range_chars: None,
                }));
            }
            events.push(egui::Event::Key {
                key: egui::Key::Enter,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            });
            let mut sent = false;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.memory_mut(|m| m.request_focus(egui::Id::unique("agent_chat_prompt")));
                    sent |= matches!(chat.draw(ui, "{}"), Intent::Submit);
                },
            );
            frame.textures_delta.clear();
            assert_ne!(sent, composing);
            if sent {
                assert_eq!(chat.input, "질문");
            }
        }
    }

    #[test]
    fn narrow_panel_and_all_six_settings_render_without_sending() {
        let ctx = egui::Context::default();
        let mut chat = Chat::new();
        let counts = Provider::ALL.len();
        assert_eq!(counts, 6);
        for provider in Provider::ALL {
            chat.provider = provider;
            assert!(!chat.consent_tip("{}").starts_with('\n'));
            for settings in [false, true] {
                chat.settings = settings;
                let mut frame = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(egui::Rect::from_min_size(
                            egui::Pos2::ZERO,
                            egui::vec2(280., 480.),
                        )),
                        ..Default::default()
                    },
                    |ui| {
                        assert!(matches!(chat.draw(ui, "{}"), Intent::None));
                    },
                );
                frame.textures_delta.clear();
                assert!(chat.run.is_none());
            }
        }
    }
}
