use std::process::Command;

use crossterm::event::{Event, KeyCode};
use indoc::formatdoc;
use ratatui::{
    DefaultTerminal, Frame,
    layout::{Alignment, Constraint},
    style::Stylize,
    symbols::border,
    text::Line,
    widgets::{Block, Borders, Clear, ListState, Paragraph},
};
use regex::regex;
use talescribe_protocol::{
    entry,
    prompt::{self, Prompt},
};
use tempfile::NamedTempFile;
use tui_input::{Input, backend::crossterm::EventHandler};

use crate::{App, Keybind, State, TuiError, build_help};

enum EntryAction {
    Edit,
    Complete,
    Back,
    Abort,
}

static ENTRY_KEYBINDS: &[Keybind<EntryAction>] = &[
    Keybind {
        code: KeyCode::Char('e'),
        action: EntryAction::Edit,
        name: "edit",
    },
    Keybind {
        code: KeyCode::Char('c'),
        action: EntryAction::Complete,
        name: "complete",
    },
    Keybind {
        code: KeyCode::Char('b'),
        action: EntryAction::Back,
        name: "back",
    },
    Keybind {
        code: KeyCode::Char('q'),
        action: EntryAction::Abort,
        name: "abort",
    },
];

pub fn draw_entry(frame: &mut Frame, content: &str, name: &Option<Input>) {
    let area = frame.area();

    let help = build_help(ENTRY_KEYBINDS);
    let block = Block::new()
        .borders(Borders::TOP | Borders::BOTTOM)
        .title(Line::from(" talescribe > create entry ").bold())
        .title_bottom(help)
        .title_alignment(Alignment::Center);

    frame.render_widget(Paragraph::new(content).block(block), area);

    if let Some(input) = name {
        let input_block = Block::bordered()
            .border_set(border::THICK)
            .title(Line::from(" name ").bold().left_aligned());

        let centered_area = area.centered(Constraint::Percentage(60), Constraint::Length(3));

        frame.render_widget(Clear, centered_area);

        let scroll = input.visual_scroll(centered_area.width as usize - 3);
        let line = Line::from(input.value());
        let paragraph = Paragraph::new(line).scroll((0, scroll as u16));

        frame.render_widget(paragraph.block(input_block), centered_area);
        frame.set_cursor_position((
            centered_area.x + input.visual_cursor() as u16 - scroll as u16 + 1,
            centered_area.y + 1,
        ));
    }
}

pub fn handle_entry_event(
    app: &mut App,
    event: &Event,
    terminal: &mut DefaultTerminal,
    content: String,
    prompts: Vec<Prompt>,
    name: Option<Input>,
) -> anyhow::Result<State> {
    if let Some(input) = name {
        handle_input_event(app, event, content, prompts, input)
    } else {
        handle_normal_event(app, event, terminal, content, prompts, name)
    }
}

fn handle_input_event(
    app: &mut App,
    event: &Event,
    content: String,
    prompts: Vec<Prompt>,
    mut input: Input,
) -> anyhow::Result<State> {
    if let Event::Key(key) = event {
        match key.code {
            KeyCode::Enter => {
                let r = serde_json::from_str(
                    app.send(entry::Request::Complete {
                        name: input.value().to_owned(),
                    })?
                    .as_ref(),
                )?;

                if !matches!(r, entry::Response::Success) {
                    return Err(TuiError::UnexpectedResponse.into());
                }

                return Ok(State::Idle);
            }
            KeyCode::Esc => {
                return Ok(State::Entry {
                    content,
                    prompts,
                    name: None,
                });
            }
            _ => {
                input.handle_event(event);

                return Ok(State::Entry {
                    content,
                    prompts,
                    name: Some(input),
                });
            }
        };
    }

    Ok(State::Entry {
        content,
        prompts,
        name: Some(input),
    })
}

fn handle_normal_event(
    app: &mut App,
    event: &Event,
    terminal: &mut DefaultTerminal,
    content: String,
    prompts: Vec<Prompt>,
    name: Option<Input>,
) -> anyhow::Result<State> {
    let Event::Key(key) = event else {
        return Ok(State::Entry {
            content,
            prompts,
            name,
        });
    };

    if !key.kind.is_press() {
        return Ok(State::Entry {
            content,
            prompts,
            name,
        });
    }

    let Some(keybind) = ENTRY_KEYBINDS.iter().find(|k| k.code == key.code) else {
        return Ok(State::Entry {
            content,
            prompts,
            name,
        });
    };

    match keybind.action {
        EntryAction::Edit => {
            let content = launch_entry_editor(terminal, content.as_ref())?;

            let r = serde_json::from_str(app.send(entry::Request::Edit { content })?.as_ref())?;

            if !matches!(r, entry::Response::Success) {
                return Err(TuiError::UnexpectedResponse.into());
            }

            let r = serde_json::from_str(app.send(entry::Request::Get)?.as_ref())?;

            let entry::Response::Content { content, prompts } = r else {
                return Err(TuiError::UnexpectedResponse.into());
            };

            Ok(State::Entry {
                content,
                prompts,
                name,
            })
        }
        EntryAction::Complete => Ok(State::Entry {
            content,
            prompts,
            name: Some(Input::default()),
        }),
        EntryAction::Back => {
            let r = serde_json::from_str(app.send(entry::Request::Back)?.as_ref())?;

            if !matches!(r, entry::Response::Success) {
                return Err(TuiError::UnexpectedResponse.into());
            }

            let r = serde_json::from_str(app.send(prompt::Request::Get)?.as_ref())?;

            let prompt::Response::Content { content } = r else {
                return Err(TuiError::UnexpectedResponse.into());
            };
            let mut list_state = ListState::default();

            if !content.is_empty() {
                list_state.select_first();
            }

            Ok(State::Prompt {
                prompts: content,
                list_state,
            })
        }
        EntryAction::Abort => {
            let r = serde_json::from_str(app.send(entry::Request::Abort)?.as_ref())?;

            if !matches!(r, entry::Response::Success) {
                return Err(TuiError::UnexpectedResponse.into());
            }

            Ok(State::Idle)
        }
    }
}

fn launch_entry_editor(terminal: &mut DefaultTerminal, content: &str) -> anyhow::Result<String> {
    let file = NamedTempFile::with_suffix(".md")?;

    std::fs::write(
        file.path(),
        formatdoc! {"
        {content}
        <!--
        holy cow, you're writing an entry
        -->
        "},
    )?;

    crossterm::terminal::disable_raw_mode()?;
    crossterm::execute!(std::io::stdout(), crossterm::terminal::LeaveAlternateScreen)?;

    Command::new(std::env::var("EDITOR")?)
        .arg(file.path())
        .status()?;

    crossterm::terminal::enable_raw_mode()?;
    crossterm::execute!(std::io::stdout(), crossterm::terminal::EnterAlternateScreen)?;

    terminal.clear()?;

    let content = std::fs::read_to_string(file.path())?;
    let re = regex!(r"(?s)<!--.*?-->");

    Ok(re.replace(&content, "").into())
}
