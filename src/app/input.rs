use std::sync::Arc;
use std::time::Duration;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::layout::Rect;
use tokio::sync::mpsc;

use crate::player::Player;
use crate::providers::Track;
use crate::queue::Queue;

use super::AppMsg;
use super::playback::{
    add_next_to_queue, add_to_queue, change_volume, open_lyrics, play_adjacent, play_queue_track,
    play_result, radio_prefetch, remove_from_queue, request_cover, seek_by, seek_to, shuffle_queue,
    spawn_player, submit_search, toggle_favorite, undo_last,
};
use super::state::{
    App, ContentTarget, FilterState, Focus, Message, NameContext, Overlay, PathAction, StatsView,
    UndoAction,
};

const VOLUME_STEP: i16 = 5;
const SEEK_STEP: i32 = 5;
const SEEK_STEP_LARGE: i32 = 30;

/// Evento de ratón: click en la barra = seek absoluto por posición; rueda =
/// volumen; click en panel = foco y click en fila = selección. Solo se
/// procesa con el overlay cerrado (sobre un overlay el ratón no actúa).
/// Devuelve true si el estado cambió y hay que repintar.
pub(super) fn handle_mouse(
    app: &mut App,
    mouse: MouseEvent,
    player: &Arc<dyn Player>,
    tx: &mpsc::UnboundedSender<AppMsg>,
) -> bool {
    // La captura puede apagarse en caliente desde el menú de opciones (RF-70);
    // aunque el terminal aún envíe algún evento, se ignoran.
    if !app.mouse {
        return false;
    }
    if !matches!(app.overlay, Overlay::Closed) {
        return false;
    }
    match mouse.kind {
        MouseEventKind::ScrollUp => {
            change_volume(app, player, tx, VOLUME_STEP);
            true
        }
        MouseEventKind::ScrollDown => {
            change_volume(app, player, tx, -VOLUME_STEP);
            true
        }
        MouseEventKind::Down(MouseButton::Left) => {
            let pos = (mouse.column, mouse.row);
            if app.areas.player.contains(pos.into()) {
                seek_from_bar_click(app, player, tx, mouse.column);
                true
            } else if app.areas.results.contains(pos.into()) {
                clear_favorites_filter(app);
                app.focus = Focus::Browsing;
                select_row(
                    &mut app.list_state,
                    app.results.len(),
                    app.areas.results,
                    mouse.row,
                );
                true
            } else if app.areas.queue.contains(pos.into()) {
                clear_favorites_filter(app);
                app.focus = Focus::Queue;
                let visible_len = app.visible_queue().len();
                select_row(&mut app.queue_state, visible_len, app.areas.queue, mouse.row);
                true
            } else if app.areas.favorites.contains(pos.into()) {
                app.focus = Focus::Favorites;
                let visible_len = app.visible_favorites().len();
                select_row(
                    &mut app.favorites_state,
                    visible_len,
                    app.areas.favorites,
                    mouse.row,
                );
                true
            } else {
                false
            }
        }
        // Moved/Drag/etc.: sin efecto. Crossterm activa el modo «any event»
        // y repintar en cada movimiento sería una tormenta de renders.
        _ => false,
    }
}

/// Click en la gauge de progreso: la fracción del ancho interno es la
/// fracción de la duración a la que saltar.
fn seek_from_bar_click(
    app: &mut App,
    player: &Arc<dyn Player>,
    tx: &mpsc::UnboundedSender<AppMsg>,
    column: u16,
) {
    if app.queue.current.is_none() {
        return;
    }
    let Some(duration) = app.status.duration else {
        return;
    };
    let area = app.areas.player;
    let inner = area.width.saturating_sub(2) as f64;
    if inner <= 0.0 {
        return;
    }
    let offset = (column.saturating_sub(area.x + 1)) as f64;
    let ratio = (offset / inner).clamp(0.0, 1.0);
    seek_to(
        app,
        player,
        tx,
        Duration::from_secs_f64(ratio * duration.as_secs_f64()),
    );
}

/// Selecciona la fila visible de una lista a partir de la fila del terminal
/// donde cayó el click: offset de scroll + distancia al borde superior.
/// Fuera de las filas con contenido deja la selección como está.
fn select_row(state: &mut ratatui::widgets::ListState, len: usize, area: Rect, row: u16) {
    if len == 0 || row <= area.y || row >= area.y + area.height.saturating_sub(1) {
        return;
    }
    let visible = state.offset() + usize::from(row - area.y - 1);
    if visible < len {
        state.select(Some(visible));
    }
}

pub(super) fn handle_key(
    app: &mut App,
    key: KeyEvent,
    player: &Arc<dyn Player>,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    if key.modifiers.contains(KeyModifiers::CONTROL) && key.code == KeyCode::Char('c') {
        app.should_quit = true;
        return;
    }
    // F2 abre el menú de opciones (RF-70) desde cualquier foco, como en btop.
    if key.code == KeyCode::F(2) {
        super::options::open(app);
        return;
    }
    // El overlay de playlists es modal: captura todas las teclas salvo Ctrl+C.
    if !matches!(app.overlay, Overlay::Closed) {
        handle_overlay_key(app, key, player, tx);
        return;
    }
    match app.focus {
        Focus::Searching => match key.code {
            KeyCode::Enter => submit_search(app, tx),
            KeyCode::Esc | KeyCode::Tab => {
                app.history_reset();
                app.focus = Focus::Browsing;
            }
            KeyCode::BackTab => {
                app.history_reset();
                app.focus = Focus::Favorites;
            }
            KeyCode::Up => app.history_prev(),
            KeyCode::Down => app.history_next(),
            KeyCode::Right => app.accept_suggestion(),
            KeyCode::Backspace => {
                app.input.pop();
            }
            KeyCode::Char(c) => app.input.push(c),
            _ => {}
        },
        Focus::Browsing => match key.code {
            KeyCode::Tab => app.focus = app.focus.next(),
            KeyCode::BackTab => app.focus = app.focus.prev(),
            KeyCode::Enter => {
                if let Some(index) = app.selected() {
                    play_result(app, player, tx, index);
                }
            }
            KeyCode::Char('a') => {
                if let Some(index) = app.selected() {
                    add_to_queue(app, app.results[index].clone());
                }
            }
            KeyCode::Char('e') => {
                if let Some(index) = app.selected() {
                    add_next_to_queue(app, app.results[index].clone());
                }
            }
            KeyCode::Char('f') => {
                let track = app
                    .selected()
                    .and_then(|i| app.results.get(i))
                    .or_else(|| app.queue.current_track());
                toggle_favorite(app, track.cloned());
            }
            KeyCode::Char('A') => {
                let track = app
                    .selected()
                    .and_then(|i| app.results.get(i))
                    .or_else(|| app.queue.current_track());
                open_pick_playlist(app, track.cloned());
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(index) = app.selected() {
                    app.select(index.saturating_sub(1));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(index) = app.selected() {
                    app.select(index + 1);
                }
            }
            KeyCode::PageUp => {
                if let Some(index) = app.selected() {
                    app.select(index.saturating_sub(app.list_page_size));
                }
            }
            KeyCode::PageDown => {
                if let Some(index) = app.selected() {
                    app.select(index.saturating_add(app.list_page_size));
                }
            }
            KeyCode::Char('g') => app.select(0),
            KeyCode::Char('G') => app.select(usize::MAX),
            _ => playback_key(app, key, player, tx),
        },
        Focus::Queue => {
            // Con el filtro en edición las teclas alimentan el filtro, no la
            // lista (mismo patrón que favoritos).
            if matches!(app.queue_filter_state, FilterState::Editing) {
                filter_edit_key(&mut app.queue_filter, &mut app.queue_filter_state, key);
                app.queue_select(0);
                return;
            }
            match key.code {
            KeyCode::Tab => {
                clear_queue_filter(app);
                app.focus = app.focus.next();
            }
            KeyCode::BackTab => {
                clear_queue_filter(app);
                app.focus = app.focus.prev();
            }
            KeyCode::Esc => {
                // Esc suelta el filtro si estaba aplicado; si no, vuelve a
                // resultados como siempre.
                if matches!(app.queue_filter_state, FilterState::Applied) {
                    clear_queue_filter(app);
                    app.queue_select(0);
                } else {
                    app.focus = Focus::Browsing;
                }
            }
            KeyCode::Char('/') => {
                app.queue_filter.clear();
                app.queue_filter_state = FilterState::Editing;
            }
            KeyCode::Enter => {
                if let Some(index) = app
                    .queue_selected()
                    .and_then(|visible| app.queue_real_index(visible))
                {
                    play_queue_track(app, player, tx, index);
                }
            }
            KeyCode::Char('d') => remove_from_queue(app, player, tx),
            KeyCode::Char('w') => {
                if app.queue.is_empty() {
                    app.message = Some(Message::info("la cola está vacía"));
                } else {
                    app.overlay_input = format!("cola {}", crate::stats::today_string());
                    app.overlay = Overlay::NameInput(NameContext::SaveQueue);
                }
            }
            KeyCode::Char('e') => {
                if let Some(track) = app.queue_selected().and_then(|v| app.queue_at(v)) {
                    let new_index = add_next_to_queue(app, track);
                    app.queue_select_real(new_index);
                }
            }
            KeyCode::Char('f') => {
                let track = app
                    .queue_selected()
                    .and_then(|v| app.queue_at(v))
                    .or_else(|| app.queue.current_track().cloned());
                toggle_favorite(app, track);
            }
            KeyCode::Char('A') => {
                let track = app
                    .queue_selected()
                    .and_then(|v| app.queue_at(v))
                    .or_else(|| app.queue.current_track().cloned());
                open_pick_playlist(app, track);
            }
            KeyCode::Char('J') => {
                if let Some(visible) = app.queue_selected()
                    && let Some(real) = app.queue_real_index(visible)
                    && app.queue.move_down(real)
                {
                    // Mantener la posición visible, como en el contenido de playlist.
                    app.queue_select(visible);
                }
            }
            KeyCode::Char('K') => {
                if let Some(visible) = app.queue_selected()
                    && let Some(real) = app.queue_real_index(visible)
                    && app.queue.move_up(real)
                {
                    app.queue_select(visible);
                }
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if let Some(index) = app.queue_selected() {
                    app.queue_select(index.saturating_sub(1));
                }
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if let Some(index) = app.queue_selected() {
                    app.queue_select(index + 1);
                }
            }
            KeyCode::PageUp => {
                if let Some(index) = app.queue_selected() {
                    app.queue_select(index.saturating_sub(app.list_page_size));
                }
            }
            KeyCode::PageDown => {
                if let Some(index) = app.queue_selected() {
                    app.queue_select(index.saturating_add(app.list_page_size));
                }
            }
            KeyCode::Char('g') => app.queue_select(0),
            KeyCode::Char('G') => app.queue_select(usize::MAX),
            // Ir a la pista que suena: con colas largas (radio) es fácil
            // perderla de vista; la lista se desplaza hasta ella sola.
            KeyCode::Char('c') => {
                if let Some(current) = app.queue.current {
                    app.queue_select_real(current);
                } else {
                    app.message = Some(Message::info("nada en reproducción"));
                }
            }
            _ => playback_key(app, key, player, tx),
            }
        }
        Focus::Favorites => {
            // Con el filtro en edición las teclas alimentan el filtro, no la
            // lista (mismo patrón que la caja de búsqueda principal).
            if matches!(app.favorites_filter_state, FilterState::Editing) {
                filter_edit_key(
                    &mut app.favorites_filter,
                    &mut app.favorites_filter_state,
                    key,
                );
                app.favorites_select(0);
                return;
            }
            match key.code {
                KeyCode::Tab => {
                    app.favorites_filter.clear();
                    app.favorites_filter_state = FilterState::Off;
                    app.focus = app.focus.next();
                }
                KeyCode::BackTab => {
                    app.favorites_filter.clear();
                    app.favorites_filter_state = FilterState::Off;
                    app.focus = app.focus.prev();
                }
                KeyCode::Esc => {
                    // Esc suelta el filtro si estaba aplicado; si no, vuelve a
                    // resultados como siempre.
                    if matches!(app.favorites_filter_state, FilterState::Applied) {
                        app.favorites_filter.clear();
                        app.favorites_filter_state = FilterState::Off;
                        app.favorites_select(0);
                    } else {
                        app.focus = Focus::Browsing;
                    }
                }
                KeyCode::Char('/') => {
                    app.favorites_filter.clear();
                    app.favorites_filter_state = FilterState::Editing;
                }
                KeyCode::Enter => {
                    if let Some(track) = app
                        .favorites_selected()
                        .and_then(|index| app.favorite_at(index))
                    {
                        app.queue.prune_played();
                        let queue_index = app.queue.add(track);
                        play_queue_track(app, player, tx, queue_index);
                    }
                }
                KeyCode::Char('a') => {
                    if let Some(track) = app
                        .favorites_selected()
                        .and_then(|index| app.favorite_at(index))
                    {
                        add_to_queue(app, track);
                    }
                }
                KeyCode::Char('e') => {
                    if let Some(track) = app
                        .favorites_selected()
                        .and_then(|index| app.favorite_at(index))
                    {
                        add_next_to_queue(app, track);
                    }
                }
                KeyCode::Char('d') | KeyCode::Char('f') => {
                    if let Some(visible) = app.favorites_selected()
                        && let Some(real) = app.favorite_real_index(visible)
                        && let Some(track) = app.favorites.remove(real)
                    {
                        app.undo = Some(UndoAction::Favorite {
                            track: track.clone(),
                            index: real,
                        });
                        app.message = Some(Message::info(format!(
                            "quitada de favoritos: {} (u deshacer)",
                            track.title
                        )));
                        app.save_favorites();
                        if app.favorites.tracks.is_empty() {
                            app.favorites_state.select(None);
                        } else {
                            app.favorites_select(visible);
                        }
                    }
                }
                KeyCode::Char('A') => {
                    let track = app
                        .favorites_selected()
                        .and_then(|i| app.favorite_at(i))
                        .or_else(|| app.queue.current_track().cloned());
                    open_pick_playlist(app, track);
                }
                KeyCode::Up | KeyCode::Char('k') => {
                    if let Some(index) = app.favorites_selected() {
                        app.favorites_select(index.saturating_sub(1));
                    }
                }
                KeyCode::Down | KeyCode::Char('j') => {
                    if let Some(index) = app.favorites_selected() {
                        app.favorites_select(index + 1);
                    }
                }
                KeyCode::PageUp => {
                    if let Some(index) = app.favorites_selected() {
                        app.favorites_select(index.saturating_sub(app.list_page_size));
                    }
                }
                KeyCode::PageDown => {
                    if let Some(index) = app.favorites_selected() {
                        app.favorites_select(index.saturating_add(app.list_page_size));
                    }
                }
                KeyCode::Char('g') => app.favorites_select(0),
                KeyCode::Char('G') => app.favorites_select(usize::MAX),
                _ => playback_key(app, key, player, tx),
            }
        }
    }
}

/// Paleta de comandos (`:`): edición como los otros inputs de overlay; Enter
/// ejecuta el comando cuyo prefijo más largo coincida con la entrada.
fn overlay_command_key(
    app: &mut App,
    key: KeyEvent,
    player: &Arc<dyn Player>,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::Closed,
        KeyCode::Enter => {
            let input = app.overlay_input.clone();
            if !super::commands::run(app, player, tx, &input) {
                app.message = Some(Message::error(format!(
                    "comando desconocido: «{input}» — escribe : para ver los disponibles"
                )));
            }
            app.overlay = Overlay::Closed;
        }
        KeyCode::Backspace => {
            app.overlay_input.pop();
        }
        KeyCode::Char(c) => app.overlay_input.push(c),
        _ => {}
    }
}

/// Edición del filtro en vivo (favoritos y contenido de playlist): los
/// caracteres alimentan el texto; Enter pasa a «aplicado», Esc lo suelta.
/// Con el filtro vacío ambos salen a `Off` (lista completa).
fn filter_edit_key(filter: &mut String, state: &mut FilterState, key: KeyEvent) {
    match key.code {
        KeyCode::Enter => {
            *state = if filter.is_empty() {
                FilterState::Off
            } else {
                FilterState::Applied
            };
        }
        KeyCode::Esc => {
            filter.clear();
            *state = FilterState::Off;
        }
        KeyCode::Backspace => {
            filter.pop();
        }
        KeyCode::Char(c) => filter.push(c),
        _ => {}
    }
}

/// El filtro de favoritos es estado del foco: salir de él lo limpia.
fn clear_favorites_filter(app: &mut App) {
    app.favorites_filter.clear();
    app.favorites_filter_state = FilterState::Off;
}

/// El filtro de cola es estado del foco: salir de él lo limpia.
fn clear_queue_filter(app: &mut App) {
    app.queue_filter.clear();
    app.queue_filter_state = FilterState::Off;
}

/// Teclas de reproducción compartidas por los focos Browsing y Queue.
fn playback_key(
    app: &mut App,
    key: KeyEvent,
    player: &Arc<dyn Player>,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    match key.code {
        KeyCode::Char('q') => app.should_quit = true,
        KeyCode::Char('/') => app.focus = Focus::Searching,
        KeyCode::Char(' ') => spawn_player(player, tx, |p| async move { p.toggle_pause().await }),
        KeyCode::Char('s') => {
            super::playback::stop_playback(app, player, tx);
        }
        KeyCode::Char('+') | KeyCode::Char('=') => change_volume(app, player, tx, VOLUME_STEP),
        KeyCode::Char('-') => change_volume(app, player, tx, -VOLUME_STEP),
        KeyCode::Left => seek_by(app, player, tx, -seek_step(key)),
        KeyCode::Right => seek_by(app, player, tx, seek_step(key)),
        KeyCode::Char('l') => app.next_repeat_mode(),
        KeyCode::Char('S') => shuffle_queue(app),
        // v: reproducir la pista actual desde el principio; si estaba en
        // pausa, reanuda (a diferencia del seek al 0 % con `0`).
        KeyCode::Char('v') => {
            if app.queue.current_track().is_none() {
                app.message = Some(Message::info("nada en reproducción"));
            } else {
                if app.status.paused {
                    spawn_player(player, tx, |p| async move { p.toggle_pause().await });
                }
                spawn_player(player, tx, |p| async move {
                    p.seek_to(Duration::ZERO).await
                });
                app.message = Some(Message::info("reiniciando la pista"));
            }
        }
        KeyCode::Char('y') => copy_track(app),
        KeyCode::Char('?') => app.overlay = Overlay::Help,
        KeyCode::Char(':') => {
            // Paleta de comandos (focos de lista; en la búsqueda `:` sigue
            // siendo texto, como cualquier otro carácter).
            app.overlay_input.clear();
            app.overlay = Overlay::Command;
        }
        KeyCode::Char('n') => play_adjacent(app, player, tx, Queue::next_index, "fin de la cola"),
        KeyCode::Char('p') => {
            play_adjacent(app, player, tx, Queue::prev_index, "inicio de la cola")
        }
        KeyCode::Char('P') => {
            app.overlay = Overlay::List;
            app.pending_delete = None;
            if app.overlay_list_state.selected().is_none() {
                app.overlay_list_select(0);
            }
        }
        KeyCode::Char('m') => app.next_provider(),
        KeyCode::Char('L') => {
            let track = current_or_selected(app);
            open_lyrics(app, track, tx);
        }
        KeyCode::Char('i') => {
            if app.queue.current_track().is_some() {
                app.overlay = Overlay::NowPlaying;
                request_cover(app, tx);
            } else {
                app.message = Some(Message::info("nada en reproducción"));
            }
        }
        KeyCode::Char('t') => app.open_stats(),
        KeyCode::Char('X') => {
            app.overlay = Overlay::Export;
            app.overlay_list_state.select(Some(0));
        }
        KeyCode::Char('I') => {
            app.overlay_input.clear();
            app.overlay = Overlay::PathInput(PathAction::Import);
        }
        KeyCode::Char('r') => {
            app.toggle_radio();
            // Si suena la última pista de la cola, prefetch inmediato.
            radio_prefetch(app, tx);
        }
        KeyCode::Char('R') => app.next_radio_mode(),
        // u: deshacer el último borrado (cola, favoritos o playlist).
        KeyCode::Char('u') => undo_last(app),
        // o: buscar pistas del artista de la pista seleccionada (o la que suena).
        KeyCode::Char('o') => match current_or_selected(app) {
            Some(track) if !track.artist.trim().is_empty() => {
                app.input = track.artist.clone();
                app.history_reset();
                submit_search(app, tx);
            }
            _ => app.message = Some(Message::info("sin artista que buscar")),
        },
        // B: radio basada en la pista seleccionada (o la que suena): la próxima
        // expansión se siembra desde ella en vez de desde la actual.
        KeyCode::Char('B') => {
            match current_or_selected(app) {
                Some(track) => {
                    app.radio_seed = Some(track.clone());
                    if !app.radio {
                        app.toggle_radio();
                    }
                    app.message = Some(Message::info(format!(
                        "radio basada en «{}» ({})",
                        track.title, app.radio_mode
                    )));
                    radio_prefetch(app, tx);
                }
                None => app.message = Some(Message::info("sin pista que sembrar")),
            }
        }
        // 0–9: seek al 0–90 % de la pista, como mpv.
        KeyCode::Char(c) if c.is_ascii_digit() => {
            let digit = u32::from(c) - u32::from('0');
            let duration = app
                .status
                .duration
                .or_else(|| app.queue.current_track().and_then(|t| t.duration));
            match (app.status.position, duration) {
                (Some(position), Some(duration)) if !duration.is_zero() => {
                    let target = duration.mul_f64(f64::from(digit) / 10.0);
                    let delta = target.as_secs_f64() - position.as_secs_f64();
                    app.message = Some(Message::info(format!("seek al {}%", digit * 10)));
                    spawn_player(
                        player,
                        tx,
                        move |p| async move { p.seek(delta as i32).await },
                    );
                }
                _ => app.message = Some(Message::info("seek: posición o duración desconocida")),
            }
        }
        _ => {}
    }
}

/// Paso de seek según el modificador: ±5 s, con Shift ±30 s.
fn seek_step(key: KeyEvent) -> i32 {
    if key.modifiers.contains(KeyModifiers::SHIFT) {
        SEEK_STEP_LARGE
    } else {
        SEEK_STEP
    }
}

fn open_pick_playlist(app: &mut App, track: Option<Track>) {
    match track {
        Some(track) => {
            app.overlay = Overlay::Pick(track);
            // La lista incluye "nueva playlist…" aunque no haya playlists.
            app.overlay_list_state.select(Some(0));
        }
        None => app.message = Some(Message::info("nada que añadir a una playlist")),
    }
}

fn handle_overlay_key(
    app: &mut App,
    key: KeyEvent,
    player: &Arc<dyn Player>,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    let overlay = app.overlay.clone();
    match overlay {
        Overlay::Closed => {}
        Overlay::List => overlay_list_key(app, key),
        Overlay::Content(target) => overlay_content_key(app, key, player, tx, target),
        Overlay::NameInput(context) => overlay_name_key(app, key, context),
        Overlay::Pick(track) => overlay_pick_key(app, key, track),
        Overlay::Help => match key.code {
            KeyCode::Esc | KeyCode::Char('?') | KeyCode::Enter => app.overlay = Overlay::Closed,
            _ => {}
        },
        Overlay::Stats => overlay_stats_key(app, key, player, tx),
        Overlay::Export => overlay_export_key(app, key),
        Overlay::PathInput(action) => overlay_path_key(app, key, &action),
        Overlay::Command => overlay_command_key(app, key, player, tx),
        Overlay::Options => super::options::handle_key(app, key, tx),
        Overlay::Lyrics => overlay_lyrics_key(app, key),
        Overlay::NowPlaying => match key.code {
            KeyCode::Esc | KeyCode::Char('i') => app.overlay = Overlay::Closed,
            _ => {}
        },
    }
}

/// Pista para la letra: la que suena; si no, la seleccionada según el foco.
fn current_or_selected(app: &App) -> Option<Track> {
    if let Some(track) = app.queue.current_track() {
        return Some(track.clone());
    }
    match app.focus {
        Focus::Browsing => app.selected().and_then(|i| app.results.get(i)).cloned(),
        Focus::Queue => app.queue_selected().and_then(|i| app.queue_at(i)),
        Focus::Favorites => app.favorites_selected().and_then(|i| app.favorite_at(i)),
        Focus::Searching => None,
    }
}

/// Copia al portapapeles la pista que suena o la seleccionada: título,
/// artista y URL de origen.
fn copy_track(app: &mut App) {
    let Some(track) = current_or_selected(app) else {
        app.message = Some(Message::info("nada que copiar"));
        return;
    };
    let text = format!("{} — {}\n{}", track.title, track.artist, track.source_url);
    let mut clipboard = match arboard::Clipboard::new() {
        Ok(clipboard) => clipboard,
        Err(err) => {
            app.message = Some(Message::error(format!("portapapeles no disponible: {err}")));
            return;
        }
    };
    match clipboard.set_text(&text) {
        Ok(()) => {
            app.message = Some(Message::info(format!(
                "copiado al portapapeles: {}",
                track.source_url
            )))
        }
        Err(err) => app.message = Some(Message::error(format!("no se pudo copiar: {err}"))),
    }
}

/// Scroll del overlay de letras. Con letra sincronizada, cualquier scroll
/// manual desactiva el auto-seguimiento (`f` lo reactiva).
fn overlay_lyrics_key(app: &mut App, key: KeyEvent) {
    let line_count = app.lyrics_synced.as_ref().map_or_else(
        || {
            app.lyrics_text
                .as_ref()
                .map_or(1, |t| t.lines().count() as u16)
        },
        |lines| lines.len() as u16,
    );
    let max_scroll = line_count.saturating_sub(app.overlay_page_size as u16);
    let manual_scroll = |app: &mut App, f: fn(u16, u16, u16) -> u16| {
        app.lyrics_follow = false;
        app.lyrics_scroll = f(app.lyrics_scroll, max_scroll, app.overlay_page_size as u16);
    };
    match key.code {
        KeyCode::Esc | KeyCode::Char('L') => app.overlay = Overlay::Closed,
        KeyCode::Char('f') => {
            if app.lyrics_synced.is_some() {
                app.lyrics_follow = !app.lyrics_follow;
                app.message = Some(Message::info(if app.lyrics_follow {
                    "letra: siguiendo la reproducción"
                } else {
                    "letra: scroll manual"
                }));
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            manual_scroll(app, |scroll, _, _| scroll.saturating_sub(1))
        }
        KeyCode::Down | KeyCode::Char('j') => {
            manual_scroll(app, |scroll, max, _| (scroll + 1).min(max))
        }
        KeyCode::PageUp => manual_scroll(app, |scroll, _, page| scroll.saturating_sub(page)),
        KeyCode::PageDown => manual_scroll(app, |scroll, max, page| (scroll + page).min(max)),
        KeyCode::Char('g') => manual_scroll(app, |_, _, _| 0),
        KeyCode::Char('G') => manual_scroll(app, |_, max, _| max),
        _ => {}
    }
}

/// Overlay de estadísticas: pistas más escuchadas / artistas más oídos.
fn overlay_stats_key(
    app: &mut App,
    key: KeyEvent,
    player: &Arc<dyn Player>,
    tx: &mpsc::UnboundedSender<AppMsg>,
) {
    let len = match app.stats_view {
        StatsView::Artists => app.stats.top_artists().len(),
        StatsView::Top => app.stats_top.len(),
        StatsView::History => app.stats.history().len(),
    };
    match key.code {
        KeyCode::Esc | KeyCode::Char('t') => app.overlay = Overlay::Closed,
        KeyCode::Tab => {
            app.stats_view = app.stats_view.next();
            app.stats_state.select(if len > 0 { Some(0) } else { None });
        }
        KeyCode::Enter => {
            if !matches!(app.stats_view, StatsView::Artists)
                && let Some(track) = stats_selected_track(app)
                && !track.source_url.is_empty()
            {
                app.overlay = Overlay::Closed;
                app.queue.prune_played();
                let queue_index = app.queue.add(track);
                play_queue_track(app, player, tx, queue_index);
            }
        }
        KeyCode::Char('a') => {
            if !matches!(app.stats_view, StatsView::Artists)
                && let Some(track) = stats_selected_track(app)
                && !track.source_url.is_empty()
            {
                add_to_queue(app, track);
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(index) = app.stats_state.selected() {
                app.stats_select(index.saturating_sub(1));
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(index) = app.stats_state.selected() {
                app.stats_select(index + 1);
            }
        }
        KeyCode::PageUp => {
            if let Some(index) = app.stats_state.selected() {
                app.stats_select(index.saturating_sub(app.overlay_page_size));
            }
        }
        KeyCode::PageDown => {
            if let Some(index) = app.stats_state.selected() {
                app.stats_select(index.saturating_add(app.overlay_page_size));
            }
        }
        KeyCode::Char('g') => app.stats_select(0),
        KeyCode::Char('G') => app.stats_select(usize::MAX),
        _ => {}
    }
}

/// Pista seleccionada en el overlay de estadísticas según la vista activa:
/// la cache del top en «pistas», la entrada convertida en «historial».
/// En «artistas» no hay pista (la lista agrupa por artista).
fn stats_selected_track(app: &App) -> Option<Track> {
    let index = app.stats_state.selected()?;
    match app.stats_view {
        StatsView::Artists => None,
        StatsView::Top => app.stats_top.get(index).cloned(),
        StatsView::History => app.stats.history().get(index).map(|entry| entry.to_track()),
    }
}

/// Menú de exportación JSON: elige el ámbito y pide la ruta.
fn overlay_export_key(app: &mut App, key: KeyEvent) {
    use crate::portable::ExportScope;
    const SCOPES: [ExportScope; 3] = [
        ExportScope::All,
        ExportScope::Playlists,
        ExportScope::Favorites,
    ];
    match key.code {
        KeyCode::Esc | KeyCode::Char('X') => app.overlay = Overlay::Closed,
        KeyCode::Enter => {
            if let Some(index) = app.overlay_list_state.selected()
                && let Some(scope) = SCOPES.get(index)
            {
                app.overlay_input = "~/shellmusic-backup.json".to_string();
                app.overlay = Overlay::PathInput(PathAction::ExportJson(*scope));
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_state.select(Some(index.saturating_sub(1)));
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_state
                    .select(Some((index + 1).min(SCOPES.len() - 1)));
            }
        }
        _ => {}
    }
}

/// Input de ruta para exportar o importar (edición como overlay_name_key).
fn overlay_path_key(app: &mut App, key: KeyEvent, action: &PathAction) {
    match key.code {
        KeyCode::Esc => {
            app.overlay = match action {
                PathAction::ExportJson(_) => Overlay::Export,
                PathAction::ExportM3u(target) => Overlay::Content(*target),
                PathAction::Import => Overlay::Closed,
            };
        }
        KeyCode::Enter => app.run_path_action(action),
        KeyCode::Backspace => {
            app.overlay_input.pop();
        }
        KeyCode::Char(c) => app.overlay_input.push(c),
        _ => {}
    }
}

fn overlay_list_key(app: &mut App, key: KeyEvent) {
    if key.code != KeyCode::Char('d') {
        app.pending_delete = None;
    }
    match key.code {
        KeyCode::Esc | KeyCode::Char('P') => app.overlay = Overlay::Closed,
        KeyCode::Char('n') => {
            app.overlay_input.clear();
            app.overlay = Overlay::NameInput(NameContext::Plain);
        }
        KeyCode::Char('d') => {
            let Some(index) = app.overlay_list_state.selected() else {
                return;
            };
            // Las inteligentes (encabezado del listado) no se eliminan.
            if app.visible_smart_kinds().get(index).is_some() {
                app.pending_delete = None;
                app.message = Some(Message::info(
                    "las playlists inteligentes no se pueden eliminar",
                ));
                return;
            }
            let Some(stored) = app.playlist_row_to_stored(index) else {
                return;
            };
            if app.pending_delete == Some(index) {
                if let Some(playlist) = app.playlists.delete(stored) {
                    app.message = Some(Message::info(format!(
                        "playlist «{}» eliminada",
                        playlist.name
                    )));
                    app.save_playlists();
                }
                app.pending_delete = None;
                if app.playlist_row_count() == 0 {
                    app.overlay_list_state.select(None);
                } else {
                    app.overlay_list_select(index);
                }
            } else if let Some(playlist) = app.playlists.items.get(stored) {
                app.pending_delete = Some(index);
                app.message = Some(Message::info(format!(
                    "pulsa d de nuevo para eliminar «{}»",
                    playlist.name
                )));
            }
        }
        KeyCode::Enter => {
            if let Some(index) = app.overlay_list_state.selected() {
                // Visita nueva: el filtro de contenido arranca limpio.
                app.content_filter.clear();
                app.content_filter_state = FilterState::Off;
                if let Some(kind) = app.visible_smart_kinds().get(index).copied() {
                    app.smart_tracks = kind.tracks(&app.stats, &app.favorites);
                    let target = ContentTarget::Smart(kind);
                    app.overlay = Overlay::Content(target);
                    app.overlay_content_select(target, 0);
                } else if let Some(stored) = app.playlist_row_to_stored(index) {
                    let target = ContentTarget::Stored(stored);
                    app.overlay = Overlay::Content(target);
                    app.overlay_content_select(target, 0);
                }
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_select(index.saturating_sub(1));
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_select(index + 1);
            }
        }
        KeyCode::PageUp => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_select(index.saturating_sub(app.overlay_page_size));
            }
        }
        KeyCode::PageDown => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_select(index.saturating_add(app.overlay_page_size));
            }
        }
        KeyCode::Char('g') => app.overlay_list_select(0),
        KeyCode::Char('G') => app.overlay_list_select(usize::MAX),
        _ => {}
    }
}

fn overlay_content_key(
    app: &mut App,
    key: KeyEvent,
    player: &Arc<dyn Player>,
    tx: &mpsc::UnboundedSender<AppMsg>,
    target: ContentTarget,
) {
    // Edición del filtro: las teclas alimentan el texto (como en favoritos).
    if matches!(app.content_filter_state, FilterState::Editing) {
        filter_edit_key(&mut app.content_filter, &mut app.content_filter_state, key);
        app.content_select(target, 0);
        return;
    }
    let selected = app.overlay_content_state.selected();
    match key.code {
        KeyCode::Esc => {
            if matches!(app.content_filter_state, FilterState::Applied) {
                app.content_filter.clear();
                app.content_filter_state = FilterState::Off;
                app.content_select(target, 0);
            } else {
                app.overlay = Overlay::List;
            }
        }
        KeyCode::Char('/') => {
            app.content_filter.clear();
            app.content_filter_state = FilterState::Editing;
        }
        KeyCode::Enter => {
            if let Some(index) = selected
                && let Some(track) = app.content_at(target, index)
            {
                // El overlay permanece abierto para seguir gestionando la playlist.
                app.queue.prune_played();
                let queue_index = app.queue.add(track);
                play_queue_track(app, player, tx, queue_index);
            }
        }
        KeyCode::Char('a') => {
            if let Some(index) = selected
                && let Some(track) = app.content_at(target, index)
            {
                add_to_queue(app, track);
            }
        }
        // Reproducir la lista entera: encola todo y suena la primera.
        KeyCode::Char('A') => {
            let tracks = app.content_tracks(target).to_vec();
            if !tracks.is_empty() {
                let name = app.content_name(target);
                app.queue.prune_played();
                let mut first = None;
                for track in tracks {
                    let index = app.queue.add(track);
                    first.get_or_insert(index);
                }
                if let Some(first) = first {
                    app.overlay = Overlay::Closed;
                    app.message = Some(Message::info(format!("reproduciendo «{name}»")));
                    play_queue_track(app, player, tx, first);
                }
            }
        }
        KeyCode::Char('d') => {
            let ContentTarget::Stored(playlist) = target else {
                smart_readonly(app);
                return;
            };
            if let Some(visible) = selected
                && let Some(real) = app.content_real_index(target, visible)
                && let Some(track) = app.playlists.remove_track(playlist, real)
            {
                app.undo = Some(UndoAction::PlaylistTrack {
                    playlist,
                    track: track.clone(),
                    index: real,
                });
                app.message = Some(Message::info(format!(
                    "quitada de la playlist: {} (u deshacer)",
                    track.title
                )));
                app.save_playlists();
                app.content_select(target, visible);
            }
        }
        KeyCode::Char('u') => undo_last(app),
        // Ordenar el contenido: persistente en playlists guardadas, de vista
        // en las inteligentes (no se guarda).
        KeyCode::Char('s') => sort_content(app, target, crate::providers::cmp_by_title, "título"),
        KeyCode::Char('S') => {
            sort_content(app, target, crate::providers::cmp_by_artist, "artista")
        }
        // Exportar este contenido a M3U.
        KeyCode::Char('X') => {
            let name = app.content_name(target);
            app.overlay_input =
                format!("~/{}.m3u", crate::portable::sanitize_filename(&name));
            app.overlay = Overlay::PathInput(PathAction::ExportM3u(target));
        }
        KeyCode::Char('J') => {
            let ContentTarget::Stored(playlist) = target else {
                smart_readonly(app);
                return;
            };
            if let Some(visible) = selected
                && let Some(real) = app.content_real_index(target, visible)
                && app.playlists.move_track_down(playlist, real)
            {
                // Tras mover, la pista sigue siendo la misma: reanclar la
                // selección visible requiere saber dónde quedó en la lista
                // filtrada; lo más simple es mantener la posición visible.
                app.content_select(target, visible);
                app.save_playlists();
            }
        }
        KeyCode::Char('K') => {
            let ContentTarget::Stored(playlist) = target else {
                smart_readonly(app);
                return;
            };
            if let Some(visible) = selected
                && let Some(real) = app.content_real_index(target, visible)
                && app.playlists.move_track_up(playlist, real)
            {
                app.content_select(target, visible);
                app.save_playlists();
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(index) = selected {
                app.content_select(target, index.saturating_sub(1));
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(index) = selected {
                app.content_select(target, index + 1);
            }
        }
        KeyCode::PageUp => {
            if let Some(index) = selected {
                app.content_select(target, index.saturating_sub(app.overlay_page_size));
            }
        }
        KeyCode::PageDown => {
            if let Some(index) = selected {
                app.content_select(target, index.saturating_add(app.overlay_page_size));
            }
        }
        KeyCode::Char('g') => app.content_select(target, 0),
        KeyCode::Char('G') => app.content_select(target, usize::MAX),
        _ => {}
    }
}

/// Aviso único para las teclas de edición sobre una playlist inteligente.
fn smart_readonly(app: &mut App) {
    app.message = Some(Message::info(
        "las playlists inteligentes son de solo lectura",
    ));
}

/// Ordena el contenido por título o artista. Persiste en playlists guardadas;
/// en las inteligentes ordena solo la vista materializada.
fn sort_content(
    app: &mut App,
    target: ContentTarget,
    cmp: fn(&Track, &Track) -> std::cmp::Ordering,
    what: &str,
) {
    let len = app.content_tracks(target).len();
    if len < 2 {
        app.message = Some(Message::info("lista demasiado corta para ordenar"));
        return;
    }
    match target {
        ContentTarget::Stored(playlist) => {
            let Some(pl) = app.playlists.items.get_mut(playlist) else {
                return;
            };
            pl.tracks.sort_by(cmp);
            app.save_playlists();
        }
        ContentTarget::Smart(_) => {
            app.smart_tracks.sort_by(cmp);
        }
    }
    app.content_select(target, 0);
    app.message = Some(Message::info(format!("ordenado por {what}")));
}

/// Crea una playlist con el contenido actual de la cola (en orden).
fn save_queue_as_playlist(app: &mut App, name: &str) {
    if app.queue.is_empty() {
        app.message = Some(Message::info("la cola está vacía"));
        app.overlay = Overlay::Closed;
        return;
    }
    match app.playlists.create(name) {
        Ok(index) => {
            let tracks: Vec<Track> = app.queue.tracks.clone();
            for track in tracks {
                app.playlists.add_track(index, track);
            }
            app.save_playlists();
            let created = app.playlists.items[index].name.clone();
            let count = app.playlists.items[index].tracks.len();
            app.message = Some(Message::info(format!(
                "cola guardada como playlist «{created}» ({count} pistas)"
            )));
            app.overlay = Overlay::Closed;
        }
        Err(err) => app.message = Some(Message::error(err)),
    }
}

fn overlay_name_key(app: &mut App, key: KeyEvent, context: NameContext) {
    match key.code {
        KeyCode::Esc => {
            app.overlay = match context {
                NameContext::Plain => Overlay::List,
                NameContext::WithTrack(track) => Overlay::Pick(*track),
                // Viene del foco Cola, no del gestor de playlists.
                NameContext::SaveQueue => Overlay::Closed,
            };
        }
        KeyCode::Enter => {
            let name = app.overlay_input.clone();
            match context {
                NameContext::SaveQueue => {
                    save_queue_as_playlist(app, &name);
                }
                NameContext::Plain | NameContext::WithTrack(_) => {
                    match app.playlists.create(&name) {
                        Ok(index) => {
                            let created = app.playlists.items[index].name.clone();
                            app.save_playlists();
                            match context {
                                NameContext::Plain => {
                                    app.message =
                                        Some(Message::info(format!("playlist «{created}» creada")));
                                    app.overlay = Overlay::List;
                                    app.overlay_list_select(index);
                                }
                                NameContext::WithTrack(track) => {
                                    app.playlists.add_track(index, *track.clone());
                                    app.save_playlists();
                                    app.message = Some(Message::info(format!(
                                        "añadida a «{created}»: {}",
                                        track.title
                                    )));
                                    app.overlay = Overlay::Closed;
                                }
                                NameContext::SaveQueue => unreachable!("caso ya manejado"),
                            }
                        }
                        Err(err) => app.message = Some(Message::error(err)),
                    }
                }
            }
        }
        KeyCode::Backspace => {
            app.overlay_input.pop();
        }
        KeyCode::Char(c) => app.overlay_input.push(c),
        _ => {}
    }
}

fn overlay_pick_key(app: &mut App, key: KeyEvent, track: Track) {
    let count = app.playlists.items.len(); // +1 por la entrada "nueva playlist…"
    match key.code {
        KeyCode::Esc => app.overlay = Overlay::Closed,
        KeyCode::Enter => {
            if let Some(index) = app.overlay_list_state.selected() {
                if index >= count {
                    app.overlay_input.clear();
                    app.overlay = Overlay::NameInput(NameContext::WithTrack(Box::new(track)));
                } else {
                    let name = app.playlists.items[index].name.clone();
                    if app.playlists.add_track(index, track.clone()) {
                        app.message = Some(Message::info(format!(
                            "añadida a «{name}»: {}",
                            track.title
                        )));
                    } else {
                        app.message = Some(Message::info(format!(
                            "ya está en «{name}»: {}",
                            track.title
                        )));
                    }
                    app.save_playlists();
                    app.overlay = Overlay::Closed;
                }
            }
        }
        KeyCode::Up | KeyCode::Char('k') => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_state.select(Some(index.saturating_sub(1)));
            }
        }
        KeyCode::Down | KeyCode::Char('j') => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_state.select(Some((index + 1).min(count))); // count = índice de "nueva playlist…"
            }
        }
        KeyCode::PageUp => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_state
                    .select(Some(index.saturating_sub(app.overlay_page_size)));
            }
        }
        KeyCode::PageDown => {
            if let Some(index) = app.overlay_list_state.selected() {
                app.overlay_list_state
                    .select(Some(index.saturating_add(app.overlay_page_size).min(count)));
            }
        }
        KeyCode::Char('g') => app.overlay_list_state.select(Some(0)),
        KeyCode::Char('G') => app.overlay_list_state.select(Some(count)),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;
    use crate::config::Config;
    use crate::player::PlaybackStatus;
    use crate::providers::ProviderKind;

    /// Mock que cuenta las llamadas que importa la tecla `v`.
    #[derive(Default)]
    struct RecordingPlayer {
        seeks_to_zero: AtomicUsize,
        pause_toggles: AtomicUsize,
    }

    #[async_trait::async_trait]
    impl Player for RecordingPlayer {
        async fn play(&self, _url: &str, _start: Option<Duration>) -> anyhow::Result<()> {
            Ok(())
        }
        async fn toggle_pause(&self) -> anyhow::Result<()> {
            self.pause_toggles.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
        async fn stop(&self) -> anyhow::Result<()> {
            Ok(())
        }
        async fn seek(&self, _seconds: i32) -> anyhow::Result<()> {
            Ok(())
        }
        async fn seek_to(&self, position: Duration) -> anyhow::Result<()> {
            if position.is_zero() {
                self.seeks_to_zero.fetch_add(1, Ordering::SeqCst);
            }
            Ok(())
        }
        async fn set_volume(&self, _volume: u8) -> anyhow::Result<()> {
            Ok(())
        }
        async fn status(&self) -> anyhow::Result<PlaybackStatus> {
            Ok(PlaybackStatus::default())
        }
    }

    fn test_app(with_current: bool) -> App {
        let mut app = App::with_data_dir(
            &Config::default(),
            &std::env::temp_dir().join(format!(
                "shellmusic-input-test-{}-{:016x}",
                std::process::id(),
                crate::state_file::random_suffix()
            )),
        )
        .unwrap();
        app.focus = Focus::Browsing;
        if with_current {
            app.queue.add(Track {
                id: "a".to_string(),
                title: "título a".to_string(),
                artist: "artista".to_string(),
                duration: None,
                source_url: "https://example.com/a".to_string(),
                provider: ProviderKind::Youtube,
            });
            app.queue.current = Some(0);
        }
        app
    }

    fn press_v(app: &mut App, player: &Arc<dyn Player>, tx: &mpsc::UnboundedSender<AppMsg>) {
        handle_key(app, KeyEvent::from(KeyCode::Char('v')), player, tx);
    }

    #[tokio::test]
    async fn v_seeks_to_start_and_keeps_playing() {
        let mut app = test_app(true);
        let recorder = Arc::new(RecordingPlayer::default());
        let player: Arc<dyn Player> = recorder.clone();
        let (tx, _rx) = mpsc::unbounded_channel();

        press_v(&mut app, &player, &tx);
        assert!(
            app.message
                .as_ref()
                .is_some_and(|m| m.text.contains("reiniciando")),
            "aviso de reinicio"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            recorder.seeks_to_zero.load(Ordering::SeqCst),
            1,
            "un seek al inicio"
        );
        assert_eq!(
            recorder.pause_toggles.load(Ordering::SeqCst),
            0,
            "sin tocar la pausa si ya suena"
        );
    }

    #[tokio::test]
    async fn v_resumes_when_paused() {
        let mut app = test_app(true);
        app.status.paused = true;
        let recorder = Arc::new(RecordingPlayer::default());
        let player: Arc<dyn Player> = recorder.clone();
        let (tx, _rx) = mpsc::unbounded_channel();

        press_v(&mut app, &player, &tx);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            recorder.seeks_to_zero.load(Ordering::SeqCst),
            1,
            "seek al inicio"
        );
        assert_eq!(
            recorder.pause_toggles.load(Ordering::SeqCst),
            1,
            "reanuda la pausa"
        );
    }

    #[tokio::test]
    async fn v_without_current_track_warns_and_does_nothing() {
        let mut app = test_app(false);
        let recorder = Arc::new(RecordingPlayer::default());
        let player: Arc<dyn Player> = recorder.clone();
        let (tx, _rx) = mpsc::unbounded_channel();

        press_v(&mut app, &player, &tx);
        assert!(
            app.message
                .as_ref()
                .is_some_and(|m| m.text.contains("nada en reproducción")),
            "aviso de nada en reproducción"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            recorder.seeks_to_zero.load(Ordering::SeqCst),
            0,
            "sin seek si no hay pista"
        );
        assert_eq!(
            recorder.pause_toggles.load(Ordering::SeqCst),
            0,
            "sin pausa si no hay pista"
        );
    }
}
