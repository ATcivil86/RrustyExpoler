//! The stand-in picker, used by the integration test (which re-runs itself with `--pick`).
//! It reads the request, reports the scripted user actions, and answers.

use rustyfiles_dialog::proto::{PickEvent, Request, Response, read_msg, write_msg};

pub fn run() {
    let mut args = std::env::args().skip(1);
    assert_eq!(args.next().as_deref(), Some("--pick"), "the DLL starts it with --pick");
    let pipe = args.next().expect("--pick <pipe>");
    let mut f = std::fs::OpenOptions::new().read(true).write(true).open(&pipe).expect("connect");
    // (the opening events can end the dialog before the request: it is then never sent)
    let Ok(req) = read_msg::<Request>(&mut f) else { return };

    let selected = std::env::var("RF_TEST_SELECTED").expect("RF_TEST_SELECTED");
    let folder = std::env::var("RF_TEST_FOLDER").expect("RF_TEST_FOLDER");
    let name = std::path::Path::new(&selected)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();

    if req.window_events {
        write_msg(&mut f, &PickEvent::Window { hwnd: 0x1234 }).expect("the window event");
    }
    // The user selects a file, moves to a folder and changes the file type.
    write_msg(
        &mut f,
        &PickEvent::SelectionChange { paths: vec![selected.clone()], folder: folder.clone(), file_name: name },
    )
    .expect("the selection event");
    write_msg(&mut f, &PickEvent::FolderChange { folder: folder.clone() }).expect("the folder event");
    write_msg(&mut f, &PickEvent::TypeChange { index: 2 }).expect("the type event");
    // The name box's text: the next event's handler reads it back through `GetFileName`.
    write_msg(&mut f, &PickEvent::FileName { name: "typed.txt".into() }).expect("the file-name event");
    write_msg(&mut f, &PickEvent::TypeChange { index: 2 }).expect("the second type event");

    write_msg(
        &mut f,
        &Response { ok: true, paths: vec![selected], filter_index: 2, windows: false },
    )
    .expect("the answer");
}
