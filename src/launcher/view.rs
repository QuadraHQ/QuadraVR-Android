use std::f32::consts::TAU;
use std::time::Duration;

use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Paragraph, Wrap};

use super::{ACTIONS, JobKind, Launcher, Page, on_off};

const ACCENT: Color = Color::Magenta;
const SUCCESS: Color = Color::Green;
const ERROR: Color = Color::Red;
const MENU_BACKGROUND: Color = Color::Rgb(24, 21, 34);
const MUTED: Style = Style::new().add_modifier(Modifier::DIM);

#[derive(Clone, Copy)]
struct Theme(bool);

impl Theme {
    fn foreground(self, color: Color) -> Style {
        if self.0 { Style::default().fg(color) } else { Style::default() }
    }

    fn selected(self) -> Style {
        self.foreground(ACCENT).add_modifier(Modifier::BOLD)
    }
}

fn panel(title: &str) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(MUTED)
        .title_top(Span::raw(format!(" {title} ")))
}

pub fn draw(frame: &mut Frame<'_>, app: &Launcher, elapsed: Duration, color: bool) {
    let area = frame.area();
    let theme = Theme(color);
    if !app.settings.menu_transparent {
        frame.render_widget(Block::new().style(Style::new().fg(Color::White).bg(MENU_BACKGROUND)), area);
    }
    if area.width < 44 || area.height < 14 {
        frame.render_widget(Paragraph::new("enlarge the terminal").wrap(Wrap { trim: true }), area);
        return;
    }

    let [header, workspace, logs, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Min(6),
        Constraint::Length((area.height / 3).clamp(4, 15)),
        Constraint::Length(1),
    ])
    .areas(area);
    let [sidebar, center] =
        Layout::horizontal([Constraint::Length(if area.width >= 72 { 21 } else { 16 }), Constraint::Min(0)]).areas(workspace);

    frame.render_widget(
        Paragraph::new(" quadra vr").style(Style::new().add_modifier(Modifier::BOLD)),
        header,
    );
    sidebar_view(frame, sidebar, app, theme);
    match app.page {
        Page::Home => runtime_view(frame, center, app, elapsed, theme),
        Page::Settings(row) => settings_view(
            frame,
            center,
            "settings",
            row,
            theme,
            [
                ("mode", app.settings.mode()),
                ("frame rate", app.settings.fps()),
                ("menu transparent", on_off(app.settings.menu_transparent)),
            ],
        ),
        Page::Overlay(row) => settings_view(frame, center, "overlay", row, theme, app.settings.overlay.rows()),
        Page::Confirm(kind) => confirm_view(frame, center, kind, theme),
    }
    logs_view(frame, logs, app, theme);

    let hint = match app.page {
        Page::Home if app.job.is_some() => " ↑↓ select  enter open  pgup/pgdn logs  end follow",
        Page::Home => " ↑↓ select  enter open  pgup/pgdn logs  q quit",
        Page::Settings(_) | Page::Overlay(_) => " ↑↓ select  ←→ change  esc back",
        Page::Confirm(_) => " y confirm  n or esc cancel",
    };
    frame.render_widget(Paragraph::new(hint).style(MUTED), footer);
}

fn sidebar_view(frame: &mut Frame<'_>, area: Rect, app: &Launcher, theme: Theme) {
    let rows: Vec<Line<'_>> = ACTIONS
        .iter()
        .enumerate()
        .map(|(index, label)| {
            let disabled = app.job.is_some() && matches!(index, 0 | 3 | 4 | 5);
            let marker = if app.selected == index { " › " } else { "   " };
            let style = if disabled {
                MUTED
            } else if app.selected == index {
                theme.selected()
            } else {
                Style::default()
            };
            Line::styled(format!("{marker}{label}"), style)
        })
        .collect();
    frame.render_widget(Paragraph::new(rows), area);
}

fn runtime_view(frame: &mut Frame<'_>, area: Rect, app: &Launcher, elapsed: Duration, theme: Theme) {
    let panel = panel("runtime");
    let inner = panel.inner(area);
    frame.render_widget(panel, area);
    let [logo_area, status_area, detail_area] = Layout::vertical([
        Constraint::Min(0),
        Constraint::Length(inner.height.min(2)),
        Constraint::Length(inner.height.min(1)),
    ])
    .areas(inner);
    if logo_area.height > 0 {
        let height = logo_area.height.min(26).min(logo_area.width / 2);
        let width = (height * 2).min(logo_area.width);
        let position = Rect::new(
            logo_area.x,
            logo_area.y + logo_area.height.saturating_sub(height) / 2,
            logo_area.width,
            height,
        );
        let angle = if app.failed {
            0.0
        } else {
            elapsed.as_secs_f32() / crate::splash::SECONDS_PER_TURN * TAU
        };
        let lines = crate::splash::logo(angle, width as usize, height as usize, theme.0)
            .into_iter()
            .map(|row| {
                Line::from(
                    row.into_iter()
                        .map(|(ch, color)| {
                            let style = color.map_or_else(Style::default, |[r, g, b]| theme.foreground(Color::Rgb(r, g, b)));
                            Span::styled(ch.to_string(), style)
                        })
                        .collect::<Vec<_>>(),
                )
            })
            .collect::<Vec<_>>();
        frame.render_widget(Paragraph::new(lines).centered(), position);
    }

    let status_style = if app.failed {
        theme.foreground(ERROR)
    } else if app.ready && app.job.is_some() {
        theme.foreground(SUCCESS)
    } else {
        Style::default()
    };
    frame.render_widget(
        Paragraph::new(app.status.to_lowercase())
            .centered()
            .wrap(Wrap { trim: true })
            .style(status_style.add_modifier(Modifier::BOLD)),
        status_area,
    );
    if let Some(progress) = app.progress {
        let width = detail_area.width.saturating_sub(5).min(32) as usize;
        let filled = (width * progress as usize).div_ceil(100);
        let bar = format!("{}{} {progress}%", "━".repeat(filled), "─".repeat(width - filled));
        frame.render_widget(Paragraph::new(bar).centered().style(theme.foreground(ACCENT)), detail_area);
    } else if let Some(job) = &app.job
        && job.kind == JobKind::Roblox
    {
        let cpu = job.cpu.map_or_else(|| "—".into(), |cpu| format!("{cpu:.0}%"));
        let ram = job.ram.map_or_else(|| "—".into(), |bytes| format!("{} mib", bytes / 1024 / 1024));
        let elapsed = job.elapsed().as_secs();
        let metrics = format!("cpu {cpu}  ram {ram}  {}:{:02}", elapsed / 60, elapsed % 60);
        frame.render_widget(Paragraph::new(metrics).centered().style(MUTED), detail_area);
    }
}

fn settings_view(
    frame: &mut Frame<'_>,
    area: Rect,
    title: &str,
    row: usize,
    theme: Theme,
    fields: impl IntoIterator<Item = (&'static str, &'static str)>,
) {
    let panel = panel(title);
    let inner = panel.inner(area);
    frame.render_widget(panel, area);
    let start = (row + 1).saturating_sub(inner.height as usize);
    let rows = fields
        .into_iter()
        .enumerate()
        .skip(start)
        .map(|(index, (label, value))| {
            let width = 16.min((inner.width as usize).saturating_sub(value.len() + 3)).max(label.len());
            Line::styled(
                format!("{} {label:<width$} {value}", if row == index { '›' } else { ' ' }),
                if row == index { theme.selected() } else { Style::default() },
            )
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(rows), inner);
}

fn confirm_view(frame: &mut Frame<'_>, area: Rect, kind: JobKind, theme: Theme) {
    let title = if kind == JobKind::Reinstall { "reinstall?" } else { "clear data?" };
    let panel = panel(title);
    let inner = panel.inner(area);
    frame.render_widget(panel, area);
    frame.render_widget(
        Paragraph::new(kind.confirmation().to_lowercase())
            .wrap(Wrap { trim: true })
            .style(theme.foreground(ERROR)),
        inner,
    );
}

fn logs_view(frame: &mut Frame<'_>, area: Rect, app: &Launcher, theme: Theme) {
    let title = if app.scroll == 0 { "logs" } else { "logs · paused" };
    let panel = panel(title);
    let inner = panel.inner(area);
    frame.render_widget(panel, area);
    let end = app.logs.len().saturating_sub(app.scroll);
    let begin = end.saturating_sub(inner.height as usize);
    let rows = app
        .logs
        .range(begin..end)
        .map(|line| {
            let style = if line.starts_with("Error:") || line.contains("[FLog::Error]") {
                theme.foreground(ERROR)
            } else {
                Style::default()
            };
            Line::styled(line.to_lowercase(), style)
        })
        .collect::<Vec<_>>();
    frame.render_widget(Paragraph::new(rows), inner);
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::{Terminal, backend::TestBackend};

    #[test]
    fn every_view_uses_lowercase_text_and_the_terminal_background() {
        let mut terminal = Terminal::new(TestBackend::new(80, 24)).unwrap();
        let mut app = Launcher::new();
        app.settings.menu_transparent = true;
        app.status = "Starting Roblox".into();
        app.progress = Some(35);
        app.add_log("Error: Roblox Runtime");

        for page in [
            Page::Home,
            Page::Settings(0),
            Page::Overlay(0),
            Page::Overlay(super::super::OverlaySettings::ROWS - 1),
            Page::Confirm(JobKind::ClearData),
            Page::Confirm(JobKind::Reinstall),
        ] {
            app.page = page;
            terminal.draw(|frame| draw(frame, &app, Duration::ZERO, true)).unwrap();
            let cells = terminal.backend().buffer().content();
            assert!(
                cells
                    .iter()
                    .all(|cell| cell.bg == Color::Reset && !cell.modifier.contains(Modifier::REVERSED))
            );
            assert!(cells.iter().all(|cell| !cell.symbol().chars().any(char::is_uppercase)));
        }
        app.settings.menu_transparent = false;
        terminal.draw(|frame| draw(frame, &app, Duration::ZERO, true)).unwrap();
        assert!(terminal.backend().buffer().content().iter().all(|cell| cell.bg == MENU_BACKGROUND));
    }
}
