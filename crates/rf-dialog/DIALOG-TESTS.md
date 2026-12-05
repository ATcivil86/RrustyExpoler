# Open / Save dialog: the live session

This PR makes the dialog answer like Windows' dialog while the picker is open, without adding
any controls, save rules or shell namespace work. It is the first of the Open/Save dialog
series; the later PRs build on it.

## What it covers

- **Opening events**, in the order measured on Windows 11 26H2: `OnTypeChange` when the dialog
  has a file type list, `OnFolderChanging` for the starting folder, `OnFolderChange`, then
  `OnSelectionChange` with no selection. `S_FALSE` from `OnFolderChanging` closes the dialog
  and `Show` answers `ERROR_CANCELLED`. A `Close` from an opening handler makes `Show` answer
  that handler's HRESULT.
- **Live getters**: while the picker is open, `GetFolder`, `GetFileName`,
  `GetCurrentSelection`, `GetResult`, `GetResults`, `GetSelectedItems` and `GetFileTypeIndex`
  answer the state the picker shows. An empty selection is an empty `IShellItemArray`, not an
  error.
- **Live notifications**: the picker reports selection, folder, file type and name-box changes
  as `PickEvent` frames; the DLL mirrors them into its live state and calls
  `OnSelectionChange`, `OnFolderChange` and `OnTypeChange`.
- **The picker's window**: `IOleWindow::GetWindow` answers the app's owner during the opening
  events and the picker's HWND once the picker reports it (`PickEvent::Window`). WPF's
  `OnFileOk` path reads its result through this.
- **Fallback**: if the picker cannot start or dies, Windows' own dialog is shown; the opening
  events are not sent to the app a second time.

## Wire format

The picker→DLL frames are additive: a DLL that does not ask for them (`live_events`,
`window_events`) never receives one, and an older picker never sends one. The request/answer
frame itself is unchanged.

## Tests

```
cargo test -p rf-dialog
```

runs the unit tests and `tests/semantics.rs`. The semantics test serves the wrapper in-process
and re-runs its own binary with `--pick` as the stand-in picker, so it needs no desktop. It
covers the opening order, the start-folder veto, `Close` from an opening handler, the live
getters, the picker HWND, and the final answer.

## Not in this PR

`IFileDialogCustomize` controls and keyboard, runtime setters and the update pipe, save rules,
shell namespaces, Previous Versions, collected property fields, the name-box history, packaged
apps and 32-bit registration. They follow in their own PRs.
