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
fn effort_button(text: &'static str) -> egui::ComboBox<'static> {
    sticky_combo("chat_effort", text, 82.).wrap_mode(egui::TextWrapMode::Truncate)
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
            "전송처를 확인하세요. 동의하면 모델 목록 조회와 추가 지침·질문·도구 결과 전송이 허용됩니다. 내부 편집·삭제와 직접 지정한 파일 작업은 바로 실행됩니다. 비용이 발생할 수 있습니다.",
            "Check the destination. Consent allows model lookup and sending custom instructions, messages and tool results. Edits, deletion and file operations on selected targets run immediately. Charges may apply.",
        );
        format!("{source}\n{tip}\n{summary}")
            .trim_start()
            .to_owned()
    }
    fn provider_combo(&mut self, ui: &mut Ui) {
        let old = self.provider;
        let pick = sticky_combo(
            "chat_provider",
            match old {
                Provider::Agy => "Antigravity",
                Provider::Claude => "Claude CLI",
                Provider::Local => t("로컬", "Local"),
                _ => old.title(),
            },
            98.,
        )
        .wrap_mode(egui::TextWrapMode::Truncate)
        .show_ui(ui, |ui| {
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
            let input = std::mem::take(&mut self.input);
            self.clear();
            self.input = input;
            self.error.clear()
        }
    }
    fn effort_combo(&mut self, ui: &mut Ui) {
        let tip=t("AI가 답하기 전에 얼마나 깊이 생각할지 고릅니다. 낮을수록 빠르고 높을수록 복잡한 동작을 꼼꼼히 살핍니다.","Choose how deeply the AI thinks. Lower levels favor speed. Higher levels help with complex motion.");
        let levels = self.profiles[self.provider as usize].levels(self.provider);
        let selected = self.effort.nearest(&levels);
        let text = selected.map_or(t("모델 기본값", "Default"), ReasoningEffort::title);
        ui.add_enabled_ui(levels.len() > 1, |ui| {
            effort_button(text)
                .show_ui(ui, |ui| {
                    for e in levels {
                        if field(ui.selectable_label(Some(e) == selected, e.title()), tip).clicked()
                        {
                            self.effort = e;
                            self.resolve_effort();
                        }
                    }
                })
                .response
                .on_hover_text(tip)
                .on_disabled_hover_text(t(
                    "이 모델에서는 생각하는 깊이를 바꿀 수 없습니다. 다른 모델을 골라 보세요.",
                    "This model has no adjustable reasoning levels. Choose another model.",
                ));
        });
    }
    fn model_combo(&mut self, ui: &mut Ui) {
        self.resolve_effort();
        let profile = &mut self.profiles[self.provider as usize];
        let text = if profile.model.is_empty() {
            t("모델", "Model").into()
        } else {
            crate::lang::name_tail(&profile.model, 12).replace("…", "...")
        };
        let pick = sticky_combo("chat_model", text, 104.)
            .wrap_mode(egui::TextWrapMode::Truncate)
            .show_ui(ui, |ui| {
                ui.set_max_width(260.);
                for id in &profile.models.list {
                    if field(
                        ui.selectable_label(profile.model == *id, id),
                        t(
                            "이 모델로 다음 질문을 보냅니다.",
                            "Send the next question to this model.",
                        ),
                    )
                    .clicked()
                    {
                        if self.provider == Provider::Agy {
                            if let Some((_, e)) = effort::agy_variant(id) {
                                self.effort = e;
                            }
                        }
                        profile.model = id.clone();
                        profile.models.custom = false;
                    }
                }
                if field(
                    ui.selectable_label(profile.models.custom, t("직접 입력...", "Custom ID...")),
                    t(
                        "목록에 없는 모델 이름을 직접 씁니다.",
                        "Enter an unlisted model ID.",
                    ),
                )
                .clicked()
                {
                    profile.models.custom = true;
                }
            });
        field(
            pick.response,
            t(
                "사용할 모델을 고르거나 이름을 직접 입력합니다.",
                "Choose a model or enter its ID.",
            ),
        );
    }
    fn custom_model(&mut self, ui: &mut Ui) {
        let profile = &mut self.profiles[self.provider as usize];
        if profile.models.custom {
            let _ = field(
                ui.add(
                    TextEdit::singleline(&mut profile.model)
                        .hint_text(t("모델 이름", "Model ID"))
                        .desired_width(f32::INFINITY),
                ),
                t(
                    "서버의 모델 이름을 입력하세요. CLI 기본값은 빈칸입니다.",
                    "Enter the model ID or leave blank for CLI defaults.",
                ),
            );
        }
    }
    fn instruction_settings(&mut self, ui: &mut Ui) {
        let tip = t(
            "기본 AnimStudio 지침 뒤에 덧붙일 나만의 작업 규칙을 적습니다. 예를 들어 귀족 계열은 좁고 절도 있게 걷고, 공격 전에는 묵직하게 준비하도록 적어 보세요. 이 PC에 평문으로 저장되고 선택한 AI로 전송되니 비밀번호와 키는 넣지 마세요.",
            "Add rules after the built-in instructions, such as a narrow, measured walk for nobles. They are saved locally as plain text and sent to the selected AI. Keep passwords and keys out.",
        );
        ui.horizontal_wrapped(|ui| {
            ui.label(t("추가 지침", "Custom instructions"))
                .on_hover_text(tip);
            ui.small(format!(
                "{} / {INSTRUCTION_LIMIT}",
                self.custom_instructions.chars().count()
            ));
            if ui
                .add_enabled(
                    !self.custom_instructions.is_empty(),
                    egui::Button::new(t("비우기", "Clear")),
                )
                .on_hover_text(t(
                    "내가 쓴 지침을 지우고 다음 질문부터 기본 지침만 사용합니다.",
                    "Remove your instructions and use only the built-in rules on the next request.",
                ))
                .on_disabled_hover_text(t(
                    "아직 쓴 지침이 없습니다.",
                    "There are no custom instructions to clear.",
                ))
                .clicked()
            {
                self.custom_instructions.clear();
            }
        });
        egui::ScrollArea::vertical()
            .id_salt("chat_custom_instructions")
            .max_height(ui.text_style_height(&egui::TextStyle::Body) * 4. + 10.)
            .min_scrolled_height(0.)
            .show(ui, |ui| {
                field(
                    ui.add(
                        TextEdit::multiline(&mut self.custom_instructions)
                            .id(egui::Id::unique("custom_instructions"))
                            .desired_width(f32::INFINITY)
                            .desired_rows(4)
                            .char_limit(INSTRUCTION_LIMIT),
                    ),
                    tip,
                );
            });
        if !self.instructions_safe(&self.custom_instructions) {
            ui.colored_label(ui.visuals().warn_fg_color, t(
                "키나 잘못된 문자를 지워야 추가 지침을 저장하고 보낼 수 있습니다.",
                "Remove keys or invalid characters before saving or sending these instructions.",
            ));
        }
        let view = egui::CollapsingHeader::new(t("기본 지침 보기", "View built-in instructions"))
            .id_salt("built_in_chat_policy")
            .show(ui, |ui| {
                ui.add(egui::Label::new(EDITOR_POLICY).wrap().selectable(true));
            });
        field(view.header_response, t(
            "AI가 항상 받는 작업 순서와 안전 규칙을 펼쳐 읽거나 접습니다. 이 내용은 바꿀 수 없습니다.",
            "Show or hide the read-only steps and safety rules sent with every request.",
        ));
    }

    fn configuration(&mut self, ui: &mut Ui) {
        ui.horizontal_wrapped(|ui| {
            self.provider_combo(ui);
            self.model_combo(ui);
        });
        self.custom_model(ui);
        if button(
            ui,
            t("모델 새로고침", "Refresh models"),
            t(
                "주소를 먼저 확인하세요. API는 이 서버에 키를 보내고 Antigravity는 서비스에 접속합니다. Codex와 Claude는 이 PC의 설정을 읽습니다.",
                "Check the address first. APIs send your key to this server. Antigravity contacts its service. Codex and Claude read local settings.",
            ),
        ) {
            self.refresh_models(true, ui.ctx())
        }
        let p = self.provider;
        let profile = &mut self.profiles[p as usize];
        if profile.models.rx.is_some() {
            ui.spinner();
        }
        if profile.models.fallback {
            ui.small(t(
                "조회 결과 없음 · 직접 입력하거나 기본 목록을 사용하세요.",
                "No results. Use a preset or enter an ID.",
            ));
        }
        if !self.consent
            && !profile.models.attempted
            && !matches!(p, Provider::Codex | Provider::Claude)
        {
            ui.small(t(
                "원격 목록은 전송에 동의하거나 모델 새로고침을 누르면 조회합니다.",
                "Remote lists require consent or Refresh models.",
            ));
        }
        let previous = (profile.base.clone(), profile.key.clone(), profile.env);
        let mut editing = false;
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
            }
            if !profile.env {
                ui.label(if p == Provider::Local {
                    t("API 키 (선택)", "API key (optional)")
                } else {
                    t("API 키", "API key")
                });
                editing = field(
                    ui.add(
                        TextEdit::singleline(&mut profile.key)
                            .id(egui::Id::unique(("agent_api_key", p as usize)))
                            .password(true)
                            .desired_width(f32::INFINITY),
                    ),
                    t(
                        "키는 가려서 표시하며 기본으로 메모리에만 둡니다.",
                        "Masked. Held in memory by default.",
                    ),
                )
                .has_focus();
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
        }
        if previous != (profile.base.clone(), profile.key.clone(), profile.env) {
            if previous.0 != profile.base {
                self.consent = false;
            }
            if !profile.models.custom {
                profile.model.clear()
            }
            profile.models = models::Cache {
                custom: profile.models.custom,
                ..Default::default()
            };
        }
        if !editing {
            self.refresh_models(false, ui.ctx())
        }
        ui.separator();
        self.instruction_settings(ui);
        ui.separator();
        egui::Grid::new("agent_timeouts")
            .num_columns(4)
            .spacing([6., 4.])
            .show(ui, |ui| {
                ui.spacing_mut().slider_width = 80.;
                let mut seconds_row = |label: &str, value: &mut f32, min: f32, tip: &str| {
                    ui.label(label).on_hover_text(tip);
                    let range = min..=300.;
                    field(
                        ui.add(
                            slider_widget(
                                value,
                                range.clone(),
                                egui::SliderClamping::Edits,
                                Some(0),
                                false,
                            )
                            .show_value(false),
                        ),
                        tip,
                    );
                    field(num_box(ui, value, range), tip);
                    ui.label(t("초", "s"));
                    ui.end_row();
                };
                if !p.cli() {
                    seconds_row(
                        t("대기", "Wait"),
                        &mut self.timeout,
                        10.,
                        t(
                            "한 번의 응답을 기다릴 최대 시간을 정합니다.",
                            "Set how long to wait for a response.",
                        ),
                    );
                }
                seconds_row(
                    t("승인 대기", "Approval"),
                    &mut self.approval_secs,
                    30.,
                    t(
                        "도구 실행을 허용할지 판단하는 시간입니다. 지나면 자동 거절됩니다.",
                        "Time to review a request before automatic denial.",
                    ),
                );
            });
        field(
            ui.checkbox(
                &mut self.consent,
                t("전송 동의 유지", "Remember sharing consent"),
            ),
            t(
                "한 번 동의하면 앱을 다시 열거나 모델을 바꿔도 다시 묻지 않습니다. 끄면 다음 질문 전에 다시 동의 버튼을 보여 줍니다.",
                "Keep sharing consent across restarts and model changes. Uncheck to ask again before the next message.",
            ),
        );
        field(
            ui.checkbox(
                &mut self.autosave,
                t("로그 자동 저장", "Save logs automatically"),
            ),
            t(
                "이후 대화와 도구 기록을 이 PC에 저장합니다.",
                "Save future messages and tool activity locally.",
            ),
        );
        let refresh = button(
            ui,
            t("CLI 새로고침", "Refresh CLI"),
            t(
                "anim_mcp.exe가 앱과 같은 버전인지 확인하고 Codex, Claude, Antigravity의 설치 경로와 버전을 다시 찾습니다.",
                "Check the bridge version and installed CLI paths and versions.",
            ),
        );
        if refresh || (self.probe_result.is_empty() && !cfg!(test)) {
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

    fn review(&mut self, ui: &mut Ui, summary: &str) {
        let Some(call) = self.run.as_ref().and_then(|r| r.pending.as_ref()) else {
            return;
        };
        let rect = ui.max_rect();
        let (details, actions) = rect.split_top_bottom_at_y((rect.bottom() - 30.).max(rect.top()));
        let mut content = region(ui, details, "approval_body");
        egui::ScrollArea::vertical()
            .id_salt(("review_call", call.expires))
            .min_scrolled_height(0.)
            .show(&mut content, |ui| {
                let seconds = call
                    .expires
                    .saturating_duration_since(Instant::now())
                    .as_secs();
                let level = match invocation_risk(&call.name, &call.args) {
                    Some(ToolRisk::ReadOnly) => t("조회", "Read"),
                    Some(ToolRisk::Mutate) => t("편집", "Edit"),
                    _ => t("삭제 또는 외부 접근", "Delete or external access"),
                };
                ui.strong(format!(
                    "{level} · {seconds}{} · {}",
                    t("초", "s"),
                    if crate::lang::is_english() {
                        &call.name
                    } else {
                        describe::label(&call.name)
                    }
                ));
                for (key, label) in [
                    ("scene", t("대상 작업실", "Target room")),
                    ("clone_from", t("복제 원본", "Clone from")),
                    ("from_room", t("가져올 작업실", "Source room")),
                    ("to_room", t("받을 작업실", "Destination room")),
                    ("name", t("대상 작업실", "Target room")),
                ] {
                    if key == "name" && !matches!(call.name.as_str(), "create_room" | "close_room")
                    {
                        continue;
                    }
                    let room = call.args[key].as_str().or_else(|| {
                        (key == "to_room" && call.name == "merge_room_clips").then_some("main")
                    });
                    if let Some(room) = room {
                        ui.add(egui::Label::new(format!("{label} · {room}")).wrap());
                    }
                }
                ui.small(t(
                    "파일 변경은 되돌릴 수 없습니다.",
                    "File changes cannot be undone.",
                ));
                for file in &call.files {
                    let label = if file.existed {
                        t("기존 경로 · 쓰기 시 덮어씀", "Exists · writes overwrite")
                    } else {
                        t("새 경로", "New path")
                    };
                    ui.add(egui::Label::new(format!("{label}\n{}", file.path.display())).wrap());
                }
                if let Some(desc) =
                    anim_core::tools::definition(&call.name).and_then(|v| v["description"].as_str())
                {
                    ui.add(
                        egui::Label::new(
                            if crate::lang::is_english() {
                                "Check the arguments before approving."
                            } else {
                                desc
                            }
                            .chars()
                            .take(180)
                            .collect::<String>(),
                        )
                        .wrap(),
                    );
                }
                ui.add(
                    egui::Label::new(format!("{}\n{:#}\n{summary}", call.name, call.args)).wrap(),
                );
            });
        ui.ctx().request_repaint_after(Duration::from_millis(250));
        region(ui, actions, "approval_actions").horizontal(|ui| {
            if button(
                ui,
                t("이번만 허용", "Allow once"),
                t(
                    "표시한 내용으로 한 번만 실행합니다.",
                    "Run this exact request once.",
                ),
            ) {
                self.run.as_mut().unwrap().approved = true;
            }
            if button(
                ui,
                t("거절", "Deny"),
                t("이 요청만 실행하지 않습니다.", "Skip this request."),
            ) {
                if let Some(p) = self.run.as_mut().unwrap().pending.take() {
                    self.record("tool_approval", &p.name, &p.args, "거절", 0);
                    self.record_result("rejected", &p.name, &p.args, "거절", 0);
                    p.reject()
                }
            }
            if button(
                ui,
                t("중지", "Stop"),
                t("승인과 이후 작업을 중지합니다.", "Cancel this turn."),
            ) {
                self.cancel()
            }
        });
    }
    fn messages(&self, ui: &mut Ui) {
        if self.log.is_empty() {
            ui.label(t(
                "아래에서 연결을 고르고 현재 클립에 관해 물어보세요.",
                "Choose a provider below and ask about the current clip.",
            ));
        }
        for (i, item) in self.log.iter().enumerate() {
            let get = |k: &str| item[k].as_str().unwrap_or("");
            let kind = get("event");
            let user = kind == "user_message";
            let text = get("summary");
            let clock = get("time").get(11..19).unwrap_or("");
            let bg = if user {
                ui.visuals().selection.bg_fill.gamma_multiply(0.28)
            } else {
                ui.visuals().faint_bg_color
            };
            let stroke = if user {
                ui.visuals().selection.stroke
            } else {
                ui.visuals().widgets.noninteractive.bg_stroke
            };
            egui::Frame::new()
                .corner_radius(8.)
                .fill(bg)
                .stroke(stroke)
                .inner_margin(7.)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if kind.starts_with("tool_") {
                        let (status, color) =
                            if get("status") == "blocked" || kind == "tool_blocked" {
                                (t("! 차단", "Blocked"), ui.visuals().error_fg_color)
                            } else if kind == "tool_proposed" {
                                (t("진행 중", "Running"), ui.visuals().hyperlink_color)
                            } else if get("status") == "failed" {
                                (t("실패", "Failed"), ui.visuals().error_fg_color)
                            } else if get("status") == "rejected" {
                                (t("거절", "Denied"), ui.visuals().warn_fg_color)
                            } else if get("status") == "ok" {
                                (t("완료", "Done"), egui::Color32::from_rgb(60, 170, 122))
                            } else {
                                (t("결과 미확인", "Unknown"), ui.visuals().warn_fg_color)
                            };
                        let id = ui.scope_id().with((i, get("time"), kind));
                        let mut open = ui.data(|d| d.get_temp::<bool>(id).unwrap_or_default());
                        let name = if crate::lang::is_english() {
                            get("tool")
                        } else {
                            get("description")
                        };
                        if ui
                            .button(
                                egui::RichText::new(format!(
                                    "{} {status} · {name}",
                                    if open { "▲" } else { "▼" }
                                ))
                                .color(color)
                                .strong(),
                            )
                            .on_hover_text(t(
                                "요청 값과 결과 또는 차단 이유를 펼치거나 접습니다.",
                                "Toggle arguments and result.",
                            ))
                            .clicked()
                        {
                            open = !open;
                            ui.data_mut(|d| d.insert_temp(id, open));
                        }
                        let args = describe::describe_tool_call(&item["args"]);
                        let line = if kind == "tool_blocked" || text.starts_with("실패") {
                            text.into()
                        } else {
                            format!("{args}  {text}")
                        };
                        ui.add(
                            egui::Label::new(egui::RichText::new(&line).color(color)).truncate(),
                        )
                        .on_hover_text(&line);
                        if open {
                            ui.add(
                                egui::Label::new(format!(
                                    "{} · {} ms\n{:#}\n{text}",
                                    get("tool"),
                                    item["elapsed_ms"],
                                    item["args"]
                                ))
                                .wrap(),
                            );
                        }
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            if user {
                                ui.strong(t("나", "You"));
                            } else {
                                ui.strong(get("provider"));
                                ui.small(
                                    crate::lang::name_tail(get("model"), 24).replace("…", "..."),
                                );
                            }
                            ui.small(format!("{clock} UTC"));
                            if button(
                                ui,
                                t("복사", "Copy"),
                                t("이 메시지를 복사합니다.", "Copy this message."),
                            ) {
                                ui.ctx().copy_text(text.into())
                            }
                        });
                        let mut code = false;
                        for part in text.split("\x60\x60\x60") {
                            if !part.is_empty() {
                                if code {
                                    ui.add(
                                        egui::Label::new(egui::RichText::new(part).code()).wrap(),
                                    );
                                } else {
                                    ui.add(egui::Label::new(part).wrap());
                                }
                            }
                            code = !code;
                        }
                    }
                });
            ui.add_space(5.);
        }
    }
    fn composer(&mut self, ui: &mut Ui, summary: &str, intent: &mut Intent) {
        if let Some(r) = &self.run {
            let status = r.status;
            if ui.available_height() > 75. {
                egui::ScrollArea::vertical()
                    .id_salt("next_question")
                    .min_scrolled_height(0.)
                    .max_height(42.)
                    .show(ui, |ui| {
                        field(
                            ui.add(
                                TextEdit::multiline(&mut self.input)
                                    .desired_rows(2)
                                    .desired_width(f32::INFINITY)
                                    .char_limit(16384)
                                    .hint_text(t("다음 질문 입력", "Draft next question")),
                            ),
                            t(
                                "응답이 끝나면 다음 질문을 보낼 수 있습니다.",
                                "Draft the next question while this turn finishes.",
                            ),
                        );
                    });
            }
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(status);
                if button(
                    ui,
                    t("중지", "Stop"),
                    t(
                        "다음 작업을 멈춥니다. 끝난 편집은 되돌리세요.",
                        "Stop upcoming actions. Undo completed edits separately.",
                    ),
                ) {
                    self.cancel()
                }
            });
            return;
        }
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
        egui::ScrollArea::vertical()
            .id_salt("input_text")
            .max_height(46.)
            .min_scrolled_height(0.)
            .show(ui, |ui| {
                ui.add(
                    TextEdit::multiline(&mut self.input)
                        .id(id)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY)
                        .char_limit(16384)
                        .hint_text(t("질문 입력", "Ask a question")),
                )
                .on_hover_text(t(
                    "Ctrl+Enter로 보냅니다. Enter로 줄을 바꿉니다.",
                    "Ctrl+Enter sends. Enter adds a line.",
                ));
            });
        ui.horizontal_wrapped(|ui|{
            ui.spacing_mut().item_spacing.x=3.;
            self.provider_combo(ui);
            // Keep the model and its effort selector together, including their arrows.
            if ui.available_rect_before_wrap().width()<210. {ui.end_row();}
            self.model_combo(ui);
            self.effort_combo(ui);
            if ui.available_rect_before_wrap().width()<164. {ui.end_row();}
            for folder in [false,true]{
                if button(ui,if folder{t("폴더","Folder")}else{t("+ 파일","File")},t("선택한 경로를 질문에 넣습니다. 이 범위의 파일은 다시 묻지 않고 변경할 수 있습니다.","Insert a path. Files in this selection may be changed without further prompts.")){
                    let dialog=rfd::FileDialog::new();
                    if let Some(p)=if folder{dialog.pick_folder()}else{dialog.pick_file()}{
                        if paths::safe(&p){self.input.push_str(&format!(" \"{}\" ",p.display()));self.grants.push(p)}
                        else{self.error=t("직접 접근 가능한 로컬 경로를 고르세요.","Choose a local path without links.").into()}
                    }
                }
            }

            let can=self.consent && !self.input.trim().is_empty() && !composing;
            if ui.add_enabled(can,egui::Button::new(t("전송","Send"))).on_hover_text(t("장면 요약과 질문을 보냅니다.","Send the scene summary and question.")).on_disabled_hover_text(t("질문 입력과 전송 동의를 마치세요.","Finish typing and allow sharing.")).clicked()||can&&send{*intent=Intent::Submit}
        });
        self.custom_model(ui);
        if !self.consent {
            let tip = self.consent_tip(summary);
            if button(
                ui,
                t(
                    "질문·대화·장면·도구 결과 전송 동의",
                    "Allow chat, scene and tool sharing",
                ),
                &tip,
            ) {
                self.consent = true
            }
        }
    }

    pub fn draw(&mut self, ui: &mut Ui, summary: &str) -> Intent {
        let mut intent = Intent::None;
        let active = self.run.is_some();
        let pending = self
            .run
            .as_ref()
            .is_some_and(|r| r.pending.is_some() && !r.approved);
        if !self.settings {
            self.refresh_models(false, ui.ctx())
        }
        let extra = if self.consent { 0. } else { 30. }
            + if self.profiles[self.provider as usize].models.custom {
                30.
            } else {
                0.
            };
        let [header, body, review, bottom] =
            layout(ui.available_rect_before_wrap(), active, pending, extra);
        region(ui, header, "chat_header").horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 3.;
            ui.spacing_mut().button_padding.x = 3.;
            let compact = ui.available_width() < 355.;
            ui.strong(if compact {
                t("채팅", "Chat")
            } else {
                t("에이전트 채팅", "Agent chat")
            });
            if button(
                ui,
                t("새 대화", "New"),
                t(
                    "작업을 멈추고 대화와 선택한 경로를 비웁니다.",
                    "Stop and clear messages and paths.",
                ),
            ) {
                self.clear()
            }
            if button(
                ui,
                t("로그", "Log"),
                t(
                    "기록을 복사하거나 저장 폴더를 엽니다.",
                    "Copy the log or open its folder.",
                ),
            ) {
                self.logs_open = !self.logs_open;
                self.settings = false
            }
            if ui
                .add_enabled(!active, egui::Button::new(t("설정", "Settings")))
                .on_hover_text(t(
                    "서버와 모델, 승인 대기 시간을 설정합니다.",
                    "Configure server, model and review time.",
                ))
                .on_disabled_hover_text(t(
                    "요청을 마치거나 중지하세요.",
                    "Finish or stop this request.",
                ))
                .clicked()
            {
                self.settings = !self.settings;
                self.logs_open = false
            }
            if button(
                ui,
                t("좌/우", "Side"),
                t("채팅을 반대쪽으로 옮깁니다.", "Switch sides."),
            ) {
                intent = Intent::Flip
            }
        });
        if pending {
            self.review(&mut region(ui, review, "chat_review"), summary)
        }
        if bottom.height() > 1. {
            let mut ui = region(ui, bottom, "chat_compose");
            let stroke = ui.visuals().widgets.noninteractive.bg_stroke;
            egui::Frame::new()
                .corner_radius(9.)
                .stroke(stroke)
                .inner_margin(6.)
                .show(&mut ui, |ui| {
                    egui::ScrollArea::vertical()
                        .min_scrolled_height(0.)
                        .id_salt("compose_clip")
                        .show(ui, |ui| self.composer(ui, summary, &mut intent));
                });
        }
        if body.height() > 1. {
            let mut ui = region(ui, body, "chat_body");
            if !self.error.is_empty() {
                ui.add(egui::Label::new(&self.error).truncate())
                    .on_hover_text(&self.error);
            }
            if self.logs_open {
                ui.horizontal_wrapped(|ui| {
                    if button(
                        ui,
                        t("로그 폴더 열기", "Open log folder"),
                        t(
                            "탐색기에서 저장한 대화 파일을 봅니다.",
                            "View saved conversations in Explorer.",
                        ),
                    ) {
                        if log_store::folder()
                            .and_then(|d| {
                                std::process::Command::new(
                                    std::path::PathBuf::from(std::env::var_os("SYSTEMROOT")?)
                                        .join("explorer.exe"),
                                )
                                .arg(d)
                                .spawn()
                                .ok()
                            })
                            .is_none()
                        {
                            self.error = t("로그 폴더 열기 실패", "Cannot open log folder").into()
                        }
                    }
                    if button(
                        ui,
                        t("로그 복사", "Copy log"),
                        t(
                            "현재 화면의 가려진 기록을 JSONL 형식으로 복사합니다.",
                            "Copy masked visible history as JSONL.",
                        ),
                    ) {
                        ui.ctx().copy_text(
                            self.log
                                .iter()
                                .map(Value::to_string)
                                .collect::<Vec<_>>()
                                .join("\n"),
                        )
                    }
                });
            }
            if self.settings && !active {
                egui::ScrollArea::vertical()
                    .id_salt("chat_settings")
                    .min_scrolled_height(0.)
                    .show(&mut ui, |ui| self.configuration(ui));
            } else {
                egui::ScrollArea::vertical()
                    .id_salt("messages")
                    .min_scrolled_height(0.)
                    .stick_to_bottom(true)
                    .show(&mut ui, |ui| self.messages(ui));
            }
        }
        intent
    }
}
fn region(ui: &mut Ui, r: egui::Rect, id: &str) -> Ui {
    let mut child = ui.new_child(egui::UiBuilder::new().id_salt(id).max_rect(r));
    child.set_clip_rect(ui.clip_rect().intersect(r));
    child
}
fn layout(rect: egui::Rect, active: bool, pending: bool, extra: f32) -> [egui::Rect; 4] {
    let h = rect.height().max(0.);
    let review = if pending {
        (h * 0.45).clamp(100., 255.).min(h)
    } else {
        0.
    };
    let head = (h - review).min(30.);
    let compose = if active {
        if h >= 360. {
            102.
        } else {
            44.
        }
    } else {
        122. + extra + if rect.width() < 350. { 26. } else { 0. }
    };
    let bottom = (h - review - head).min(compose).max(0.);
    let (header, rest) = rect.split_top_bottom_at_y(rect.top() + head);
    let (rest, composer) = rest.split_top_bottom_at_y(rect.bottom() - bottom);
    let (body, approval) = rest.split_top_bottom_at_y(composer.top() - review);
    [header, body, approval, composer]
}
#[test]
fn approval_actions_reserved_even_on_short_panels() {
    for h in [48., 120., 180., 260., 480., 1080.] {
        let rect = egui::Rect::from_min_size(egui::pos2(5., 100.), egui::vec2(280., h));
        let [header, body, review, composer] = layout(rect, true, true, 5000.);
        assert!(review.height() >= 30. && review.bottom() <= rect.bottom());
        assert!(
            header.bottom() <= body.top()
                && body.bottom() <= review.top()
                && review.bottom() <= composer.top()
        );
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
    fn composer_shows_low_in_place_of_permission_modes() {
        let mut chat = Chat::new();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(280., 480.));
        let mut frame = egui::Context::default().run_ui(
            egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            },
            |ui| {
                chat.draw(ui, "{}");
            },
        );
        frame.textures_delta.clear();
        for shape in &frame.shapes {
            if let egui::Shape::Text(t) = &shape.shape {
                if t.galley.text() == ReasoningEffort::Low.title() {
                    assert!(
                        t.pos.x + 78. <= shape.clip_rect.right(),
                        "effort arrow clipped at {:?}",
                        shape.clip_rect
                    );
                }
            }
        }
        let labels = frame
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert!(labels.contains(&ReasoningEffort::Low.title()), "{labels:?}");
        for old in [
            "자동",
            "수동",
            "모두 허가",
            "Auto",
            "Manual",
            "Allow all",
            "접기",
            "Hide",
        ] {
            assert!(!labels.contains(&old))
        }

        // Exercise the actual combo at its minimum width. Supply both translations
        // directly so the test never changes the process-wide language.
        let mut height = None;
        for label in ["낮음", "매우 높음", "모델 기본값", "Extra high"] {
            let bounds = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(82., 80.));
            let mut button = egui::Rect::NOTHING;
            let mut frame = egui::Context::default().run_ui(
                egui::RawInput {
                    screen_rect: Some(bounds),
                    ..Default::default()
                },
                |ui| {
                    ui.style_mut().override_font_id = Some(egui::FontId::proportional(18.));
                    ui.horizontal_wrapped(|ui| {
                        if label == "모델 기본값" {
                            ui.disable();
                        }
                        button = effort_button(label).show_ui(ui, |_| {}).response.rect;
                    });
                },
            );
            frame.textures_delta.clear();
            assert_eq!(
                button.height(),
                *height.get_or_insert(button.height()),
                "{label}"
            );
            assert!(
                frame.shapes.iter().any(|s| matches!(&s.shape,
                    egui::Shape::Text(t) if t.galley.text() == label && t.galley.rows.len() == 1
                )),
                "{label} must stay on one line"
            );
            assert!(frame.shapes.iter().any(|s| matches!(&s.shape,
                egui::Shape::Path(p) if p.points.len() == 3 && p.points.iter().all(|&point|
                    bounds.contains(point) && s.clip_rect.contains(point) && button.contains(point))
            )), "{label} arrow clipped");
        }
    }

    #[test]
    fn custom_instruction_editor_limits_paste_clears_and_previews_policy() {
        let ctx = egui::Context::default();
        let mut chat = Chat::new();
        let draw = |chat: &mut Chat, events| {
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        egui::vec2(300., 500.),
                    )),
                    events,
                    ..Default::default()
                },
                |ui| {
                    ui.style_mut().animation_time = 0.;
                    chat.instruction_settings(ui);
                },
            );
            frame.textures_delta.clear();
            frame
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((
                        t.galley.text().to_string(),
                        t.visual_bounding_rect().center(),
                    )),
                    _ => None,
                })
                .collect::<std::collections::HashMap<_, _>>()
        };
        let click = |chat: &mut Chat, pos| {
            for pressed in [true, false] {
                draw(
                    chat,
                    vec![
                        egui::Event::PointerMoved(pos),
                        egui::Event::PointerButton {
                            pos,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: Default::default(),
                        },
                    ],
                );
            }
        };
        let labels = draw(&mut chat, vec![]);
        for label in ["추가 지침", "0 / 4000", "비우기", "기본 지침 보기"] {
            assert!(labels.contains_key(label), "{label}");
        }
        assert!(!labels.contains_key(EDITOR_POLICY));
        ctx.memory_mut(|m| m.request_focus(egui::Id::unique("custom_instructions")));
        draw(&mut chat, vec![egui::Event::Paste("한".repeat(4001))]);
        assert_eq!(chat.custom_instructions.chars().count(), 4000);
        let labels = draw(&mut chat, vec![]);
        assert!(labels.contains_key("4000 / 4000"));
        click(&mut chat, labels["비우기"]);
        assert!(chat.custom_instructions.is_empty());
        let labels = draw(&mut chat, vec![]);
        click(&mut chat, labels["기본 지침 보기"]);
        assert!(draw(&mut chat, vec![]).contains_key(EDITOR_POLICY));
    }

    #[test]
    fn narrow_panel_and_all_seven_settings_render_without_sending() {
        let ctx = egui::Context::default();
        let mut chat = Chat::new();
        let counts = Provider::ALL.len();
        assert_eq!(counts, 7);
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

#[test]
fn long_chat_approval_click_reaches_fixed_button() {
    let ctx = egui::Context::default();
    let mut chat = Chat::new();
    let (tx, events) = mpsc::sync_channel(4);
    let bus = Bus {
        tx,
        stop: Arc::new(AtomicBool::new(false)),
        ctx: ctx.clone(),
    };
    let _rx = bus
        .propose(
            "capture_viewport".into(),
            json!({"times":vec![0.0;256]}),
            Arc::new(AtomicBool::new(true)),
        )
        .unwrap();
    let Event::Call(proposal) = events.recv().unwrap() else {
        panic!()
    };
    chat.run = Some(Run {
        bus,
        events,
        stamp: TargetStamp::default(),
        cli: false,
        pending: Some(proposal),
        approved: false,
        grouped: None,
        status: "",
        started: Instant::now(),
    });
    for _ in 0..40 {
        chat.message("assistant_message", &"long text\n".repeat(25))
    }
    click_approval(&mut chat, &ctx);
}

#[cfg(test)]
pub(crate) fn click_approval(chat: &mut Chat, ctx: &egui::Context) {
    let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(300., 250.));
    let mut pos = egui::Pos2::ZERO;
    for stage in 0..3 {
        let mut events = vec![];
        if stage > 0 {
            events.push(egui::Event::PointerMoved(pos));
            events.push(egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: stage == 1,
                modifiers: Default::default(),
            });
        }
        let mut frame = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(rect),
                events,
                ..Default::default()
            },
            |ui| {
                let approval = layout(ui.available_rect_before_wrap(), true, true, 0.)[2];
                pos = egui::pos2(approval.left() + 16., approval.bottom() - 19.);
                chat.draw(ui, "{}");
            },
        );
        frame.textures_delta.clear();
    }
    assert!(chat.run.as_ref().unwrap().approved);
}

#[test]
fn api_key_focus_loss_and_agy_selection_do_not_start_remote_lookup() {
    let ctx = egui::Context::default();
    let mut chat = Chat::new();
    let index = Provider::OpenAI as usize;
    let key_id = egui::Id::unique(("agent_api_key", index));
    for stage in 0..3 {
        let mut out = ctx.run_ui(
            egui::RawInput {
                events: if stage == 1 {
                    vec![egui::Event::Text("third-party-canary".into())]
                } else {
                    vec![]
                },
                ..Default::default()
            },
            |ui| {
                if stage < 2 {
                    ui.memory_mut(|m| m.request_focus(key_id))
                }
                if stage == 2 {
                    ui.memory_mut(|m| m.surrender_focus(key_id))
                }
                chat.configuration(ui);
            },
        );
        out.textures_delta.clear();
        assert!(!chat.consent && !chat.profiles[index].models.attempted);
        if stage == 1 {
            assert!(ctx.memory(|m| m.has_focus(key_id)));
            assert_eq!(chat.profiles[index].key, "third-party-canary");
        }
    }
    assert!(!ctx.memory(|m| m.has_focus(key_id)));
    assert_eq!(chat.profiles[index].key, "third-party-canary");
    assert_eq!(chat.profiles[index].base, Provider::OpenAI.base());
    chat.provider = Provider::Agy;
    let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
        chat.draw(ui, "{}");
    });
    out.textures_delta.clear();
    assert!(!chat.profiles[Provider::Agy as usize].models.attempted);
}
