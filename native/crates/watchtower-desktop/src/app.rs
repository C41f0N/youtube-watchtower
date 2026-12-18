//! Iced application shell for Watchtower native desktop.

use iced::widget::{button, column, container, row, text, text_input};
use iced::{Alignment, Element, Length, Task};

use crate::runtime::{AppRuntime, SearchHit};
use watchtower_core::config::ModelStatus;
#[derive(Debug, Clone)]
pub enum Message {
    QueryChanged(String),
    SearchPressed,
    SearchResults(Result<Vec<SearchHit>, String>),
    ModelCheck,
    ModelStatus(ModelStatus),
    AutoStart,
    AutoPause,
    AutoAction(Result<serde_json::Value, String>),
    AutoStatus(serde_json::Value),
    SeedList(Result<Vec<serde_json::Value>, String>),
    RefreshSeeds,
    CreateSeedPressed,
    SeedValueChanged(String),
    SeedCreated(Result<String, String>),
    Tick,
}

enum Screen {
    Setup,
    Main,
}

struct SetupScreen {
    status: Option<ModelStatus>,
    seed_value: String,
    saving: bool,
    seed_result: Option<Result<String, String>>,
}

struct MainScreen {
    query: String,
    results: Option<Result<Vec<SearchHit>, String>>,
    searching: bool,
    auto_status: Option<serde_json::Value>,
    seeds: Option<Result<Vec<serde_json::Value>, String>>,
    seed_value: String,
    seed_kind: String,
    seed_channel_only: bool,
}

pub struct WatchtowerApp {
    runtime: AppRuntime,
    screen: Screen,
    setup: SetupScreen,
    main: MainScreen,
}

impl WatchtowerApp {
    pub fn new(runtime: AppRuntime) -> (Self, Task<Message>) {
        let rt = runtime.clone();
        let app = Self {
            runtime,
            screen: Screen::Setup,
            setup: SetupScreen {
                status: None,
                seed_value: String::new(),
                saving: false,
                seed_result: None,
            },
            main: MainScreen {
                query: String::new(),
                results: None,
                searching: false,
                auto_status: None,
                seeds: None,
                seed_value: String::new(),
                seed_kind: "channel".to_string(),
                seed_channel_only: false,
            },
        };
        let check_rt = rt.clone();
        let seeds_rt = rt.clone();
        let check = Task::perform(
            async move { check_rt.model_status().await },
            Message::ModelStatus,
        );
        let seeds_task = Task::perform(
            async move { seeds_rt.seed_list().await },
            Message::SeedList,
        );
        (app, Task::batch([check, seeds_task]))
    }

    pub fn title(&self) -> String {
        String::from("Watchtower")
    }

    pub fn update(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::QueryChanged(value) => {
                self.main.query = value;
                Task::none()
            }
            Message::SearchPressed => {
                let query = self.main.query.trim().to_string();
                if query.is_empty() {
                    return Task::none();
                }
                self.main.searching = true;
                self.main.results = None;
                let runtime = self.runtime.clone();
                Task::perform(
                    async move { runtime.search(&query, 50).await },
                    Message::SearchResults,
                )
            }
            Message::SearchResults(results) => {
                self.main.searching = false;
                self.main.results = Some(results);
                Task::none()
            }
            Message::ModelCheck => {
                let runtime = self.runtime.clone();
                Task::perform(
                    async move { runtime.model_status().await },
                    Message::ModelStatus,
                )
            }
            Message::ModelStatus(result) => {
                self.setup.status = Some(result);
                Task::none()
            }
            Message::AutoStart => {
                let runtime = self.runtime.clone();
                Task::perform(
                    async move { runtime.auto_start().await },
                    Message::AutoAction,
                )
            }
            Message::AutoPause => {
                let runtime = self.runtime.clone();
                Task::perform(
                    async move { runtime.auto_pause().await },
                    Message::AutoAction,
                )
            }
            Message::AutoAction(result) => {
                if let Ok(v) = result {
                    self.main.auto_status = Some(v);
                }
                Task::none()
            }
            Message::AutoStatus(value) => {
                self.main.auto_status = Some(value);
                Task::none()
            }
            Message::RefreshSeeds => {
                let runtime = self.runtime.clone();
                Task::perform(
                    async move { runtime.seed_list().await },
                    Message::SeedList,
                )
            }
            Message::SeedList(result) => {
                self.main.seeds = Some(result);
                Task::none()
            }
            Message::SeedValueChanged(value) => {
                self.setup.seed_value = value;
                Task::none()
            }
            Message::CreateSeedPressed => {
                let value = self.setup.seed_value.trim().to_string();
                if value.is_empty() {
                    return Task::none();
                }
                self.setup.saving = true;
                let runtime = self.runtime.clone();
                let kind = "channel".to_string();
                Task::perform(
                    async move { runtime.create_seed(&kind, &value, false).await },
                    Message::SeedCreated,
                )
            }
            Message::SeedCreated(result) => {
                self.setup.saving = false;
                let ok = result.is_ok();
                self.setup.seed_result = Some(result);
                if ok {
                    self.setup.seed_value.clear();
                }
                // Refresh seed list on main screen too
                let runtime = self.runtime.clone();
                Task::perform(
                    async move { runtime.seed_list().await },
                    Message::SeedList,
                )
            }
            Message::Tick => {
                let runtime = self.runtime.clone();
                Task::perform(
                    async move { runtime.auto_status().await },
                    Message::AutoStatus,
                )
            }
        }
    }

    pub fn subscription(&self) -> iced::Subscription<Message> {
        use iced::time;
        time::every(std::time::Duration::from_secs(2)).map(|_| Message::Tick)
    }

    pub fn view(&self) -> Element<Message> {
        let content = match self.screen {
            Screen::Setup => self.setup_view(),
            Screen::Main => self.main_view(),
        };
        container(content)
            .width(Length::Fill)
            .height(Length::Fill)
            .align_x(Alignment::Center)
            .align_y(Alignment::Center)
            .padding(20)
            .into()
    }

    fn setup_view(&self) -> Element<Message> {
        let title = text("Watchtower").size(34);
        let subtitle = text("First run — set up the embedding model and your first seed")
            .size(16)
            .color(iced::Color::from_rgb(0.6, 0.6, 0.6));

        let model_panel = match &self.setup.status {
            None => column![
                text("Model: not checked").size(14),
                button("Check model").on_press(Message::ModelCheck),
            ]
            .spacing(6)
            .into(),
            Some(st) => model_status_view(st),
        };

        let seed_panel = column![
            text("First seed").size(16),
            text_input("channel or video URL", &self.setup.seed_value)
                .on_input(Message::SeedValueChanged)
                .on_submit(Message::CreateSeedPressed)
                .padding(8),
            button("Add seed").on_press(Message::CreateSeedPressed),
            match &self.setup.seed_result {
                None => text(""),
                Some(Ok(id)) => text(format!("Seed created: {id}")).size(13).into(),
                Some(Err(e)) => text(format!("Seed error: {e}")).size(13).color(iced::Color::from_rgb(1.0, 0.3, 0.3)).into(),
            },
        ]
        .spacing(8);

        let finish = button("Finish setup").on_press(Message::Tick);

        column![
            title,
            subtitle,
            model_panel,
            seed_panel,
            finish,
        ]
        .spacing(16)
        .max_width(640)
        .into()
    }

    fn main_view(&self) -> Element<Message> {
        let header = row![
            text("Watchtower").size(24),
        ]
        .spacing(10)
        .align_y(Alignment::Center);

        let search_input = text_input("Search videos", &self.main.query)
            .on_input(Message::QueryChanged)
            .on_submit(Message::SearchPressed)
            .padding(8);

        let search_button = button("Search").on_press(Message::SearchPressed);

        let results_view: Element<Message> = match &self.main.results {
            None => text("").into(),
            Some(Ok(hits)) => {
                let items: Vec<Element<Message>> = hits
                    .iter()
                    .map(|h| {
                        column![
                            text(&h.title).size(15),
                            text(&h.url).size(12).color(iced::Color::from_rgb(0.5, 0.5, 0.5)),
                        ]
                        .spacing(2)
                        .into()
                    })
                    .collect();
                column![
                    text(format!("{} results", hits.len())).size(13),
                    column(items).spacing(5),
                ]
                .into()
            }
            Some(Err(e)) => text(format!("Error: {e}")).color(iced::Color::from_rgb(1.0, 0.3, 0.3)).into(),
        };

        let status = if self.main.searching {
            text("Searching...")
        } else {
            text("")
        };

        let search_section = column![
            row![search_input, search_button].spacing(8),
            status,
            results_view,
        ]
        .spacing(10);

        let auto_panel = self.auto_panel();
        let seeds_panel = self.seeds_panel();

        column![
            header,
            search_section,
            auto_panel,
            seeds_panel,
        ]
        .spacing(16)
        .max_width(900)
        .into()
    }

    fn auto_panel(&self) -> Element<Message> {
        let status_text = match &self.main.auto_status {
            None => "Auto Crawl: unknown".to_string(),
            Some(v) => {
                let s = v.get("status").and_then(|x| x.as_str()).unwrap_or("?");
                let ds = v.get("desired_state").and_then(|x| x.as_str()).unwrap_or("?");
                format!("Auto Crawl: {} (desired: {})", s, ds)
            }
        };

        let (start_label, start_msg) = match &self.main.auto_status {
            Some(v) => {
                let status = v.get("status").and_then(|x| x.as_str()).unwrap_or("");
                if status == "running" {
                    ("Pause Auto Crawl", Message::AutoPause)
                } else {
                    ("Start Auto Crawl", Message::AutoStart)
                }
            }
            _ => ("Start Auto Crawl", Message::AutoStart),
        };

        column![
            text("Auto Crawl").size(16),
            text(status_text).size(12),
            row![
                button(start_label).on_press(start_msg),
                button("Refresh").on_press(Message::Tick),
            ]
            .spacing(8),
        ]
        .spacing(6)
        .into()
    }

    fn seeds_panel(&self) -> Element<Message> {
        let rows = match &self.main.seeds {
            None => vec![],
            Some(Ok(seeds)) => seeds
                .iter()
                .map(|s| {
                    let kind = s.get("kind").and_then(|x| x.as_str()).unwrap_or("?");
                    let value = s.get("value").and_then(|x| x.as_str()).unwrap_or("?");
                    let status = s.get("status").and_then(|x| x.as_str()).unwrap_or("?");
                    row![
                        text(kind).size(12).width(Length::Fixed(60.0)),
                        text(value).size(12),
                        text(status).size(11).color(iced::Color::from_rgb(0.5, 0.5, 0.5)),
                    ]
                    .spacing(8)
                    .into()
                })
                .collect(),
            Some(Err(e)) => vec![text(format!("Seed list error: {e}")).size(12)
                .color(iced::Color::from_rgb(1.0, 0.3, 0.3))
                .into()],
        };

        column![
            text("Seeds").size(16),
            column(rows).spacing(4),
            row![
                text_input("channel/video URL", &self.main.seed_value)
                    .on_input(|v| Message::SeedValueChanged(v))
                    .padding(6),
                button("Add").on_press(Message::CreateSeedPressed),
            ]
            .spacing(8),
        ]
        .spacing(8)
        .into()
    }
}

fn model_status_view(st: &ModelStatus) -> Element<Message> {
    let pct = if st.total_bytes > 0 {
        (st.downloaded_bytes as f64 / st.total_bytes as f64 * 100.0) as u32
    } else {
        0
    };
    column![
        text("Model").size(16),
        text(format!("state: {} ({})", st.state, if st.ready { "ready" } else { "not ready" }))
            .size(13),
        text(format!("progress: {pct}%")).size(13),
        if let Some(err) = &st.error {
            text(format!("error: {err}")).size(13).color(iced::Color::from_rgb(1.0, 0.3, 0.3))
        } else {
            text("").into()
        },
    ]
    .spacing(4)
    .into()
}
