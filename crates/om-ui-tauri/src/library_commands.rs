//! The Tauri commands of the library browser. Each hands one closure to the control thread (see
//! `library`), which owns the hub; the answer is the browser's whole view, so the front end redraws
//! from one reply and never keeps a second copy of the library's state. Commands that change
//! something answer with the view of the same window the front end last asked for.

use crate::commands::ShellState;
use crate::library::{self, LibraryView};
use om_engine::DjEngine;
use om_ui::library::hub::{LibraryHub, LibraryPanel};
use om_ui::library::{SuggestionError, TrackLoader};
use serde::Deserialize;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::State;

/// The rows the front end draws: from `first`, `count` of them.
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Window {
    pub first: usize,
    pub count: usize,
}

/// Runs `act` on the panel, then answers with the view of `window`, reusing the cached history DTO
/// while unchanged.
fn act(
    state: &ShellState,
    window: Window,
    act: impl FnOnce(&mut LibraryPanel) + Send + 'static,
) -> Result<LibraryView, String> {
    let cache = state.library.view_cache();
    state.library.call(move |panel| {
        act(panel);
        library::view_cached(panel, &cache, window.first, window.count)
    })
}

/// The browser as it is now.
#[tauri::command(async)]
pub fn library_view(window: Window, state: State<'_, ShellState>) -> Result<LibraryView, String> {
    act(&state, window, |_| {})
}

/// The search box's text changed. The front end debounces and commits (Enter) on its side, so the
/// shell applies the query now and answers with matching rows.
#[tauri::command(async)]
pub fn library_search(
    text: String,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        panel.set_query_now(&text);
    })
}

/// Escape in the search box: the query is dropped.
#[tauri::command(async)]
pub fn library_clear_search(
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, |panel| panel.clear_query())
}

/// A click on sidebar line `kind`/`playlist_id`/`path` (a heading does nothing). The stable
/// identity is used rather than the flattened index, which can move when the tree changes.
#[tauri::command(async)]
pub fn library_select_sidebar(
    kind: String,
    playlist_id: i64,
    path: String,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        if let Some(kind) = library::sidebar_kind(&kind) {
            panel.select_sidebar_kind(kind, playlist_id, &path);
        }
    })
}

/// A header click: sorts by the column, flipping direction on a second click.
#[tauri::command(async)]
pub fn library_sort(
    column: i32,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        panel.sort_by_column(column);
    })
}

/// A click on a row; `extend` (shift) selects from the first selected row to it.
#[tauri::command(async)]
pub fn library_select_row(
    row: usize,
    extend: bool,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        if extend {
            panel.extend_selection(row);
        } else {
            panel.select_row(row);
        }
    })
}

/// A key while no text box has the keyboard: `up`, `down`, `enter`, `p`, `/`. Answers with what it
/// did (`search`, `moved`, `activated`, `edited`, `ignored`) beside the view.
#[tauri::command(async)]
pub fn library_key(
    key: String,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<(String, LibraryView), String> {
    let cache = state.library.view_cache();
    state.library.call(move |panel| {
        let outcome = library::key(panel, &key).to_owned();
        (
            outcome,
            library::view_cached(panel, &cache, window.first, window.count),
        )
    })
}

/// A double-click: loads the row into the suggested deck.
#[tauri::command(async)]
pub fn library_activate(
    row: usize,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        let _ = panel.activate_row(row);
    })
}

/// Loads library track `track_id` into `deck` (a drop on a deck, or a button); the reason it did
/// not load is the browser's status line.
#[tauri::command(async)]
pub fn library_load(
    deck: usize,
    track_id: i64,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        let _ = panel.load_track_id(deck, track_id);
    })
}

/// A double-click, Enter or Load in the history view: loads its track into the suggested deck.
#[tauri::command(async)]
pub fn library_history_load(
    track_id: i64,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        let _ = panel.activate_history_track(track_id);
    })
}

/// History's next (older) page.
#[tauri::command(async)]
pub fn library_history_more(
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, |panel| {
        panel.load_more_history();
    })
}

/// History's previous (newer) page.
#[tauri::command(async)]
pub fn library_history_newer(
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, |panel| {
        panel.newer_history();
    })
}

/// "Analyse": queues the selected rows for analysis.
#[tauri::command(async)]
pub fn library_analyse(
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, |panel| {
        panel.prep_selected();
    })
}

/// Splits stems for the selection, or cancels it (`cancel`); the toolbar offers both only with stems.
#[tauri::command(async)]
pub fn library_stems(
    cancel: bool,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        if cancel {
            panel.cancel_stems_selected();
        } else {
            panel.prepare_stems();
        }
    })
}

/// The playlist name box: `new-playlist`, `new-folder`, `rename`, `text`, `submit` or `cancel`.
#[tauri::command(async)]
pub fn library_name(
    action: String,
    text: Option<String>,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    let cache = state.library.view_cache();
    state.library.call(move |panel| {
        library::name_action(panel, &action, text.as_deref());
        library::view_cached(panel, &cache, window.first, window.count)
    })
}

/// "Delete playlist": asks on the first press and deletes on the second (see the status line).
#[tauri::command(async)]
pub fn library_delete_playlist(
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, |panel| panel.delete_playlist())
}

/// "Locate": points a missing track at the file the user chose for it.
#[tauri::command(async)]
pub fn library_locate_track(
    track_id: i64,
    path: String,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        panel.locate_track(track_id, PathBuf::from(path));
    })
}

/// "Remove": drops a missing track from the library; its file is never touched.
#[tauri::command(async)]
pub fn library_remove_track(
    track_id: i64,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        panel.remove_track(track_id);
    })
}

/// "Remove from playlist": takes the selected rows out of the playlist shown.
#[tauri::command(async)]
pub fn library_remove_from_playlist(
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, |panel| {
        panel.remove_selected_from_playlist();
    })
}

/// Track `track_id` dropped on playlist `playlist_id`: it, or the whole selection when it is part
/// of it, joins the playlist.
#[tauri::command(async)]
pub fn library_drop_on_playlist(
    playlist_id: i64,
    track_id: i64,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        let description = om_ui::library::describe_track_drag(track_id);
        panel.drop_on_playlist(playlist_id, &description);
    })
}

/// A playlist or folder dropped on a folder (`folder`), or on the Playlists heading (none).
#[tauri::command(async)]
pub fn library_drop_playlist(
    playlist_id: i64,
    folder: Option<i64>,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        panel.drop_playlist_on(playlist_id, folder);
    })
}

/// The track on `source` dropped on row `target` of the open playlist: reorders it.
#[tauri::command(async)]
pub fn library_drop_on_row(
    source: usize,
    target: usize,
    window: Window,
    state: State<'_, ShellState>,
) -> Result<LibraryView, String> {
    act(&state, window, move |panel| {
        panel.drop_on_row(source, target);
    })
}

/// The selected tracks as text for the clipboard, one per line.
#[tauri::command(async)]
pub fn library_copy(state: State<'_, ShellState>) -> Result<String, String> {
    state.library.call(|panel| panel.selected_summary())
}

/// Runs the DJ's answer to a suggested cue on the control thread, which owns the loader.
fn answer_suggestion(
    state: &ShellState,
    engine: Arc<DjEngine>,
    answer: impl FnOnce(&mut TrackLoader, &DjEngine, &om_library::Library) -> Result<(), SuggestionError>
        + Send
        + 'static,
) -> Result<(), String> {
    state.library.call(move |panel| {
        let hub = panel.hub().clone();
        let mut hub = hub.borrow_mut();
        let LibraryHub {
            loader, services, ..
        } = &mut *hub;
        answer(loader, &engine, services.library()).map_err(|error| error.to_string())
    })?
}

/// Saves the suggested cue at `frame` of track `track_id` on the deck's first empty pad.
#[tauri::command(async)]
pub fn cue_suggestion_accept(
    deck: usize,
    track_id: i64,
    frame: i64,
    engine: State<'_, Arc<DjEngine>>,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    answer_suggestion(
        &state,
        engine.inner().clone(),
        move |loader, engine, library| {
            loader
                .accept_cue_suggestion(engine, library, deck, track_id, frame)
                .map(drop)
        },
    )
}

/// Hides the suggested cue at `frame` of track `track_id` for good.
#[tauri::command(async)]
pub fn cue_suggestion_dismiss(
    deck: usize,
    track_id: i64,
    frame: i64,
    engine: State<'_, Arc<DjEngine>>,
    state: State<'_, ShellState>,
) -> Result<(), String> {
    answer_suggestion(
        &state,
        engine.inner().clone(),
        move |loader, engine, library| {
            loader.dismiss_cue_suggestion(engine, library, deck, track_id, frame)
        },
    )
}
