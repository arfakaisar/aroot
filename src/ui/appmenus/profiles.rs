//! Curated app profiles: each app's real menu titles, items and shortcuts (browsers, File Explorer as Finder, VS Code, Terminal, Discord, Spotify, Studio, OBS, Blender, Steam, Obsidian, Notepad, Office, GitHub Desktop).

use super::*;

/// The curated menus of a known app.
pub fn profile_set(p: Profile, c: &Ctx) -> Set {
    let b = B { c };
    let mut settings = None;
    let menus = match p {
        Profile::Chromium(br) => chromium(&b, br, &mut settings),
        Profile::Firefox => firefox(&b),
        Profile::Finder => finder(&b),
        Profile::VsCode => {
            settings = Some(b.k("Settings…", "Ctrl+,"));
            vscode(&b)
        }
        Profile::Terminal => {
            settings = Some(b.k("Settings…", "Ctrl+,"));
            terminal(&b)
        }
        Profile::Discord => discord(&b),
        Profile::Spotify => spotify(&b),
        Profile::RobloxStudio => {
            settings = Some(b.k("Studio Settings…", "Alt+S"));
            roblox_studio(&b)
        }
        Profile::Obs => obs(&b),
        Profile::Blender => blender(&b),
        Profile::Steam => steam(&b),
        Profile::Obsidian => {
            settings = Some(b.k("Settings…", "Ctrl+,"));
            obsidian(&b)
        }
        Profile::Notepad => notepad(&b),
        Profile::Word | Profile::Excel | Profile::PowerPoint => office(&b, p),
        Profile::GitHubDesktop => {
            settings = Some(b.k("Options…", "Ctrl+,"));
            github_desktop(&b)
        }
    };
    Set { menus: finish(menus), settings }
}

pub(super) fn chromium(b: &B, br: Browser, settings: &mut Option<MenuItem>) -> Vec<AppMenu> {
    let private = match br {
        Browser::Edge => "New InPrivate Window",
        Browser::Chrome | Browser::Chromium => "New Incognito Window",
        Browser::Brave | Browser::Opera => "New Private Window",
    };
    let opera = br == Browser::Opera;
    if opera {
        *settings = Some(b.k("Settings…", "Alt+P"));
    }
    let file = vec![
        b.k("New Tab", "Ctrl+T"),
        b.k("New Window", "Ctrl+N"),
        b.k(private, "Ctrl+Shift+N"),
        b.k("Reopen Closed Tab", "Ctrl+Shift+T"),
        b.k("Open File…", "Ctrl+O"),
        b.k("Open Location…", "Ctrl+L"),
        sep(),
        b.k("Close Tab", "Ctrl+W"),
        b.close_window(),
        b.k("Save Page As…", "Ctrl+S"),
        sep(),
        b.k("Print…", "Ctrl+P"),
    ];
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![b.k("Paste and Match Style", "Ctrl+Shift+V")],
        vec![sep(), b.k("Find…", "Ctrl+F"), b.k("Find Next", "Ctrl+G"), b.k("Find Previous", "Ctrl+Shift+G")],
        b.edit_tail(),
    ]);
    let mut view = Vec::new();
    match br {
        Browser::Edge => view.push(b.k("Always Show Favorites Bar", "Ctrl+Shift+B")),
        Browser::Opera => {}
        _ => view.push(b.k("Always Show Bookmarks Bar", "Ctrl+Shift+B")),
    }
    if !view.is_empty() {
        view.push(sep());
    }
    view.extend([b.k("Reload This Page", "Ctrl+R"), b.k("Force Reload This Page", "Ctrl+Shift+R"), sep(), b.k("Enter Full Screen", "F11"), sep()]);
    view.extend(b.zoom());
    view.push(sep());
    let dev = if opera {
        vec![b.k("View Source", "Ctrl+U"), b.k("Developer Tools", "Ctrl+Shift+I")]
    } else {
        vec![b.k("View Source", "Ctrl+U"), b.k("Developer Tools", "Ctrl+Shift+I"), b.k("JavaScript Console", "Ctrl+Shift+J"), b.k("Inspect Elements", "Ctrl+Shift+C")]
    };
    view.push(MenuItem::submenu("Developer", dev));
    let mut history = Vec::new();
    if !opera {
        history.push(b.k("Home", "Alt+Home"));
    }
    history.extend([
        b.k("Back", "Alt+←"),
        b.k("Forward", "Alt+→"),
        sep(),
        b.k("Show Full History", "Ctrl+H"),
        sep(),
        b.k("Clear Browsing Data…", "Ctrl+Shift+Del"),
    ]);
    let (bm_title, bookmarks) = match br {
        Browser::Edge => (
            "Favorites",
            vec![
                b.k("Show All Favorites", "Ctrl+Shift+O"),
                sep(),
                b.k("Add This Page to Favorites…", "Ctrl+D"),
                b.k("Add Open Pages to Favorites…", "Ctrl+Shift+D"),
                sep(),
                b.k("Collections", "Ctrl+Shift+Y"),
            ],
        ),
        Browser::Opera => ("Bookmarks", vec![b.k("Show All Bookmarks", "Ctrl+Shift+B"), sep(), b.k("Bookmark This Tab…", "Ctrl+D")]),
        _ => (
            "Bookmarks",
            vec![b.k("Bookmark Manager", "Ctrl+Shift+O"), sep(), b.k("Bookmark This Tab…", "Ctrl+D"), b.k("Bookmark All Tabs…", "Ctrl+Shift+D")],
        ),
    };
    let mut win = cat(vec![b.tabs(), vec![sep(), b.k("Downloads", "Ctrl+J")]]);
    if opera {
        win.push(b.k("Extensions", "Ctrl+Shift+E"));
    } else {
        win.push(b.k("Task Manager", "Shift+Esc"));
    }
    let help_items = match br {
        Browser::Chrome => vec![open_item("Chrome Help", "https://support.google.com/chrome")],
        Browser::Edge => vec![open_item("Microsoft Edge Help", "https://support.microsoft.com/microsoft-edge")],
        Browser::Brave => vec![open_item("Brave Help", "https://support.brave.com")],
        Browser::Opera => vec![open_item("Opera Help", "https://help.opera.com")],
        Browser::Chromium => Vec::new(),
    };
    vec![menu("File", file), menu("Edit", edit), menu("View", view), menu("History", history), menu(bm_title, bookmarks), window(win), help(help_items)]
}

pub(super) fn firefox(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New Tab", "Ctrl+T"),
        b.k("New Window", "Ctrl+N"),
        b.k("New Private Window", "Ctrl+Shift+P"),
        b.k("Open File…", "Ctrl+O"),
        b.k("Open Location…", "Ctrl+L"),
        sep(),
        b.k("Close Tab", "Ctrl+W"),
        b.close_window(),
        b.k("Save Page As…", "Ctrl+S"),
        sep(),
        b.k("Print…", "Ctrl+P"),
    ];
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![b.k("Paste Without Formatting", "Ctrl+Shift+V")],
        vec![sep(), b.k("Find in Page…", "Ctrl+F"), b.k("Find Again", "Ctrl+G"), b.k("Find Previous", "Ctrl+Shift+G")],
        b.edit_tail(),
    ]);
    let view = cat(vec![
        vec![MenuItem::submenu("Sidebar", vec![b.k("Bookmarks", "Ctrl+B"), b.k("History", "Ctrl+H")]), sep()],
        vec![b.k("Reload", "Ctrl+R"), b.k("Force Reload", "Ctrl+Shift+R"), sep()],
        b.zoom(),
        vec![sep(), b.k("Reader View", "F9"), b.k("Enter Full Screen", "F11")],
    ]);
    let history = vec![
        b.k("Show All History", "Ctrl+Shift+H"),
        sep(),
        b.k("Back", "Alt+←"),
        b.k("Forward", "Alt+→"),
        b.k("Home", "Alt+Home"),
        sep(),
        b.k("Reopen Closed Tab", "Ctrl+Shift+T"),
        b.k("Reopen Closed Window", "Ctrl+Shift+N"),
        sep(),
        b.k("Clear Recent History…", "Ctrl+Shift+Del"),
    ];
    let bookmarks = vec![
        b.k("Bookmark Current Tab…", "Ctrl+D"),
        b.k("Bookmark All Tabs…", "Ctrl+Shift+D"),
        sep(),
        b.k("Manage Bookmarks", "Ctrl+Shift+O"),
        b.k("Bookmarks Toolbar", "Ctrl+Shift+B"),
    ];
    let tools = vec![
        b.k("Downloads", "Ctrl+J"),
        b.k("Add-ons and Themes", "Ctrl+Shift+A"),
        sep(),
        MenuItem::submenu(
            "Browser Tools",
            vec![
                b.k("Web Developer Tools", "Ctrl+Shift+I"),
                b.k("Browser Console", "Ctrl+Shift+J"),
                b.k("Responsive Design Mode", "Ctrl+Shift+M"),
                b.k("Page Source", "Ctrl+U"),
            ],
        ),
        b.k("Page Info", "Ctrl+I"),
    ];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("View", view),
        menu("History", history),
        menu("Bookmarks", bookmarks),
        menu("Tools", tools),
        window(b.tabs()),
        help(vec![open_item("Firefox Help", "https://support.mozilla.org/products/firefox")]),
    ]
}

/// File Explorer as macOS Finder, including the desktop (Finder with no window in front).
pub(super) fn finder(b: &B) -> Vec<AppMenu> {
    let desk = b.c.desktop;
    let new_window = if desk { open_item("New Window", "explorer.exe") } else { b.k("New Window", "Ctrl+N") };
    let mut file = vec![new_window];
    if !desk {
        file.push(b.k("New Tab", "Ctrl+T"));
    }
    file.extend([b.kd("New Folder", "Ctrl+Shift+N"), b.kd("Open", "Enter"), sep()]);
    if !desk {
        file.extend([b.k("Close Tab", "Ctrl+W"), b.close_window(), sep()]);
    }
    file.extend([b.kd("Get Info", "Alt+Enter"), b.kd("Rename", "F2")]);
    if !desk {
        file.push(b.k("Copy as Path", "Ctrl+Shift+C"));
    }
    file.extend([sep(), b.kd("Move to Trash", "Del"), b.kd("Delete Immediately…", "Shift+Del")]);
    let mut edit = vec![
        b.kd("Undo", "Ctrl+Z"),
        b.kd("Redo", "Ctrl+Y"),
        sep(),
        b.kd("Cut", "Ctrl+X"),
        b.kd("Copy", "Ctrl+C"),
        b.kd("Paste", "Ctrl+V"),
        b.kd("Select All", "Ctrl+A"),
    ];
    if !desk {
        edit.extend([sep(), b.k("Find…", "Ctrl+F")]);
    }
    let mut view = Vec::new();
    if !desk {
        view.extend([
            b.k("as Large Icons", "Ctrl+Shift+2"),
            b.k("as Medium Icons", "Ctrl+Shift+3"),
            b.k("as List", "Ctrl+Shift+5"),
            b.k("as Details", "Ctrl+Shift+6"),
            b.k("as Tiles", "Ctrl+Shift+7"),
            b.k("as Content", "Ctrl+Shift+8"),
            sep(),
            b.k("Preview Pane", "Alt+P"),
            b.k("Details Pane", "Alt+Shift+P"),
            sep(),
        ]);
    }
    view.push(b.kd("Refresh", "F5"));
    if !desk {
        view.push(b.k("Enter Full Screen", "F11"));
    }
    let mut go = Vec::new();
    if !desk {
        go.extend([b.k("Back", "Alt+←"), b.k("Forward", "Alt+→"), b.k("Enclosing Folder", "Alt+↑"), sep()]);
    }
    go.extend([
        open_item("Recents", "shell:Recent"),
        open_item("Documents", "shell:Personal"),
        open_item("Desktop", "shell:Desktop"),
        open_item("Downloads", "shell:Downloads"),
        open_item("Home", "shell:Profile"),
        open_item("Pictures", "shell:My Pictures"),
        sep(),
        open_item("This PC", "shell:MyComputerFolder"),
        open_item("Network", "shell:NetworkPlacesFolder"),
        open_item("Applications", "shell:AppsFolder"),
        open_item("Trash", "shell:RecycleBinFolder"),
        sep(),
    ]);
    // The address bar in a window; on the desktop, Run takes a folder path just as well.
    go.push(if desk { key_item("Go to Folder…", "Win+R") } else { b.k("Go to Folder…", "Ctrl+L") });
    let win = if desk { Vec::new() } else { b.tabs() };
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("View", view),
        menu("Go", go),
        window(win),
        help(vec![b.kd("File Explorer Help", "F1")]),
    ]
}

pub(super) fn vscode(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New Text File", "Ctrl+N"),
        b.k("New Window", "Ctrl+Shift+N"),
        sep(),
        b.k("Open File…", "Ctrl+O"),
        b.k("Open Folder…", "Ctrl+K Ctrl+O"),
        b.k("Open Recent…", "Ctrl+R"),
        sep(),
        b.k("Save", "Ctrl+S"),
        b.k("Save As…", "Ctrl+Shift+S"),
        b.k("Save All", "Ctrl+K S"),
        sep(),
        b.k("Keyboard Shortcuts", "Ctrl+K Ctrl+S"),
        sep(),
        b.k("Close Editor", "Ctrl+F4"),
        b.k("Close Folder", "Ctrl+K F"),
        b.close_window(),
    ];
    let edit = cat(vec![
        vec![b.k("Undo", "Ctrl+Z"), b.k("Redo", "Ctrl+Y"), sep(), b.k("Cut", "Ctrl+X"), b.k("Copy", "Ctrl+C"), b.k("Paste", "Ctrl+V"), b.k("Paste from History…", "Win+V")],
        vec![
            sep(),
            b.k("Find…", "Ctrl+F"),
            b.k("Replace…", "Ctrl+H"),
            sep(),
            b.k("Find in Files…", "Ctrl+Shift+F"),
            b.k("Replace in Files…", "Ctrl+Shift+H"),
            sep(),
            b.k("Toggle Line Comment", "Ctrl+/"),
            b.k("Toggle Block Comment", "Alt+Shift+A"),
        ],
        b.edit_tail(),
    ]);
    let selection = vec![
        b.k("Select All", "Ctrl+A"),
        b.k("Expand Selection", "Alt+Shift+→"),
        b.k("Shrink Selection", "Alt+Shift+←"),
        sep(),
        b.k("Copy Line Up", "Alt+Shift+↑"),
        b.k("Copy Line Down", "Alt+Shift+↓"),
        b.k("Move Line Up", "Alt+↑"),
        b.k("Move Line Down", "Alt+↓"),
        sep(),
        b.k("Add Cursor Above", "Ctrl+Alt+↑"),
        b.k("Add Cursor Below", "Ctrl+Alt+↓"),
        b.k("Add Next Occurrence", "Ctrl+D"),
        b.k("Select All Occurrences", "Ctrl+Shift+L"),
    ];
    let view = cat(vec![
        vec![
            b.k("Command Palette…", "Ctrl+Shift+P"),
            sep(),
            b.k("Explorer", "Ctrl+Shift+E"),
            b.k("Search", "Ctrl+Shift+F"),
            b.k("Source Control", "Ctrl+Shift+G"),
            b.k("Run and Debug", "Ctrl+Shift+D"),
            b.k("Extensions", "Ctrl+Shift+X"),
            sep(),
            b.k("Problems", "Ctrl+Shift+M"),
            b.k("Output", "Ctrl+Shift+U"),
            b.k("Debug Console", "Ctrl+Shift+Y"),
            b.k("Terminal", "Ctrl+`"),
            sep(),
            b.k("Primary Side Bar", "Ctrl+B"),
            b.k("Panel", "Ctrl+J"),
            b.k("Word Wrap", "Alt+Z"),
            b.k("Zen Mode", "Ctrl+K Z"),
            b.k("Enter Full Screen", "F11"),
            sep(),
        ],
        vec![b.k("Zoom In", "Ctrl+="), b.k("Zoom Out", "Ctrl+-")],
    ]);
    let go = vec![
        b.k("Back", "Alt+←"),
        b.k("Forward", "Alt+→"),
        sep(),
        b.k("Go to File…", "Ctrl+P"),
        b.k("Go to Symbol in Workspace…", "Ctrl+T"),
        b.k("Go to Symbol in Editor…", "Ctrl+Shift+O"),
        b.k("Go to Line/Column…", "Ctrl+G"),
        b.k("Go to Bracket", "Ctrl+Shift+\\"),
        sep(),
        b.k("Go to Definition", "F12"),
        b.k("Go to References", "Shift+F12"),
        sep(),
        b.k("Next Problem", "F8"),
        b.k("Previous Problem", "Shift+F8"),
    ];
    let run = vec![
        b.k("Start Debugging", "F5"),
        b.k("Run Without Debugging", "Ctrl+F5"),
        b.k("Stop Debugging", "Shift+F5"),
        b.k("Restart Debugging", "Ctrl+Shift+F5"),
        sep(),
        b.k("Step Over", "F10"),
        b.k("Step Into", "F11"),
        b.k("Step Out", "Shift+F11"),
        sep(),
        b.k("Toggle Breakpoint", "F9"),
    ];
    let terminal = vec![b.k("New Terminal", "Ctrl+Shift+`"), b.k("Split Terminal", "Ctrl+Shift+5"), sep(), b.k("Run Build Task…", "Ctrl+Shift+B")];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("Selection", selection),
        menu("View", view),
        menu("Go", go),
        menu("Run", run),
        menu("Terminal", terminal),
        window(vec![b.k("Show Next Editor", "Ctrl+PgDn"), b.k("Show Previous Editor", "Ctrl+PgUp")]),
        help(vec![
            b.k("Keyboard Shortcuts Reference", "Ctrl+K Ctrl+R"),
            sep(),
            open_item("Documentation", "https://code.visualstudio.com/docs"),
        ]),
    ]
}

/// Windows Terminal as macOS Terminal (Shell, Edit, View, Window, Help).
pub(super) fn terminal(b: &B) -> Vec<AppMenu> {
    let shell = vec![
        b.k("New Tab", "Ctrl+Shift+T"),
        b.k("New Window", "Ctrl+Shift+N"),
        b.k("Duplicate Tab", "Ctrl+Shift+D"),
        MenuItem::submenu("Split Pane", vec![b.k("Duplicate", "Alt+Shift+D"), b.k("Right", "Alt+Shift+="), b.k("Down", "Alt+Shift+-")]),
        sep(),
        b.k("Close Pane", "Ctrl+Shift+W"),
        b.close_window(),
    ];
    let edit = vec![
        b.k("Copy", "Ctrl+Shift+C"),
        b.k("Paste", "Ctrl+Shift+V"),
        b.k("Paste from History…", "Win+V"),
        b.k("Select All", "Ctrl+Shift+A"),
        sep(),
        b.k("Find…", "Ctrl+Shift+F"),
        b.k("Command Palette…", "Ctrl+Shift+P"),
        sep(),
        b.k("Emoji & Symbols", "Win+."),
    ];
    let view = cat(vec![
        b.zoom(),
        vec![sep(), b.k("Scroll to Top", "Ctrl+Shift+Home"), b.k("Scroll to Bottom", "Ctrl+Shift+End"), sep(), b.k("Enter Full Screen", "F11")],
    ]);
    vec![
        menu("Shell", shell),
        menu("Edit", edit),
        menu("View", view),
        window(b.tabs()),
        help(vec![open_item("Terminal Help", "https://learn.microsoft.com/windows/terminal/")]),
    ]
}

pub(super) fn discord(b: &B) -> Vec<AppMenu> {
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![sep(), b.k("Upload a File…", "Ctrl+Shift+U"), b.k("Emoji Picker", "Ctrl+E")],
        b.edit_tail(),
    ]);
    let view = cat(vec![
        vec![b.k("Reload", "Ctrl+R"), sep()],
        b.zoom(),
        vec![sep(), b.k("Member List", "Ctrl+U"), b.k("Pinned Messages", "Ctrl+P"), b.k("Inbox", "Ctrl+I")],
    ]);
    let go = vec![
        b.k("Find or Start a Conversation…", "Ctrl+K"),
        sep(),
        b.k("Previous Channel", "Alt+↑"),
        b.k("Next Channel", "Alt+↓"),
        b.k("Previous Unread Channel", "Alt+Shift+↑"),
        b.k("Next Unread Channel", "Alt+Shift+↓"),
        sep(),
        b.k("Previous Server", "Ctrl+Alt+↑"),
        b.k("Next Server", "Ctrl+Alt+↓"),
        sep(),
        b.k("Mark Channel as Read", "Esc"),
        b.k("Mark Server as Read", "Shift+Esc"),
    ];
    let voice = vec![b.k("Toggle Mute", "Ctrl+Shift+M"), b.k("Toggle Deafen", "Ctrl+Shift+D")];
    vec![
        menu("Edit", edit),
        menu("View", view),
        menu("Go", go),
        menu("Voice", voice),
        window(Vec::new()),
        help(vec![b.k("Keyboard Shortcuts", "Ctrl+/"), sep(), open_item("Discord Help", "https://support.discord.com")]),
    ]
}

pub(super) fn spotify(b: &B) -> Vec<AppMenu> {
    vec![
        menu("File", vec![b.k("New Playlist", "Ctrl+N")]),
        menu("Edit", cat(vec![b.edit_basic("Ctrl+Y"), b.edit_tail()])),
        menu("View", cat(vec![vec![b.k("Back", "Alt+←"), b.k("Forward", "Alt+→"), sep()], b.zoom()])),
        // Media keys: they reach Spotify wherever the focus is (and need no shortcut label).
        menu("Playback", vec![quiet_key("Play/Pause", "PlayPause"), quiet_key("Next", "NextTrack"), quiet_key("Previous", "PrevTrack")]),
        window(Vec::new()),
        help(vec![open_item("Spotify Help", "https://support.spotify.com")]),
    ]
}

pub(super) fn roblox_studio(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("Save", "Ctrl+S"),
        b.k("Save to Roblox with Notes…", "Ctrl+Alt+S"),
        b.k("Publish to Roblox…", "Alt+P"),
        sep(),
        b.close_window(),
    ];
    let edit = vec![
        b.k("Undo", "Ctrl+Z"),
        b.k("Redo", "Ctrl+Y"),
        sep(),
        b.k("Cut", "Ctrl+X"),
        b.k("Copy", "Ctrl+C"),
        b.k("Paste", "Ctrl+V"),
        b.k("Paste Into", "Ctrl+Shift+V"),
        b.k("Duplicate", "Ctrl+D"),
        b.k("Delete", "Del"),
        b.k("Select All", "Ctrl+A"),
        sep(),
        b.k("Insert Object…", "Ctrl+I"),
        sep(),
        b.k("Find All in Scripts…", "Ctrl+Shift+F"),
        b.k("Quick Open Script…", "Ctrl+P"),
    ];
    let model = vec![
        b.k("Move", "2"),
        b.k("Scale", "3"),
        b.k("Rotate", "4"),
        b.k("Local/World Space", "Ctrl+L"),
        sep(),
        b.k("Group as Model", "Ctrl+G"),
        b.k("Group as Folder", "Ctrl+Alt+G"),
        b.k("Ungroup", "Ctrl+U"),
        sep(),
        b.k("Anchor", "Alt+A"),
        b.k("Lock", "Alt+L"),
        sep(),
        b.k("Rotate 90° Around Y", "Ctrl+R"),
        b.k("Tilt 90° Around X", "Ctrl+T"),
        b.k("Focus on Selection", "F"),
    ];
    let test = vec![
        b.k("Play", "F5"),
        b.k("Run", "F8"),
        b.k("Start Server & Clients", "F7"),
        b.k("Stop", "Shift+F5"),
        sep(),
        b.k("Step Over", "F10"),
        b.k("Step Into", "F11"),
        b.k("Step Out", "Shift+F11"),
        sep(),
        b.k("Developer Console", "F9"),
    ];
    let view = vec![b.k("Command Bar", "Ctrl+9"), b.k("Search Explorer", "Ctrl+Shift+X"), b.k("Filter Properties", "Ctrl+Shift+P"), sep(), b.k("Clear Output", "Ctrl+K")];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("View", view),
        menu("Model", model),
        menu("Test", test),
        window(Vec::new()),
        help(vec![open_item("Creator Documentation", "https://create.roblox.com/docs")]),
    ]
}

pub(super) fn obs(b: &B) -> Vec<AppMenu> {
    vec![
        menu("Edit", vec![b.k("Undo", "Ctrl+Z"), b.k("Redo", "Ctrl+Y"), sep(), b.k("Copy", "Ctrl+C"), b.k("Paste", "Ctrl+V"), b.k("Remove", "Del")]),
        menu("View", vec![b.k("Full Screen Interface", "F11")]),
        window(Vec::new()),
        help(vec![open_item("OBS Help Portal", "https://obsproject.com/help")]),
    ]
}

pub(super) fn blender(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New…", "Ctrl+N"),
        b.k("Open…", "Ctrl+O"),
        b.k("Open Recent…", "Ctrl+Shift+O"),
        sep(),
        b.k("Save", "Ctrl+S"),
        b.k("Save As…", "Ctrl+Shift+S"),
    ];
    let edit = vec![
        b.k("Undo", "Ctrl+Z"),
        b.k("Redo", "Ctrl+Shift+Z"),
        b.k("Undo History…", "Ctrl+Alt+Z"),
        sep(),
        b.k("Repeat Last", "Shift+R"),
        b.k("Adjust Last Operation…", "F9"),
        sep(),
        b.k("Menu Search…", "F3"),
    ];
    let render = vec![b.k("Render Image", "F12"), b.k("Render Animation", "Ctrl+F12"), sep(), b.k("View Render", "F11"), b.k("View Animation", "Ctrl+F11")];
    let win = vec![
        b.k("Next Workspace", "Ctrl+PgDn"),
        b.k("Previous Workspace", "Ctrl+PgUp"),
        sep(),
        b.k("Toggle Maximize Area", "Ctrl+Space"),
        b.k("Toggle Fullscreen Area", "Ctrl+Alt+Space"),
    ];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("Render", render),
        window(win),
        help(vec![open_item("Blender Manual", "https://docs.blender.org/manual/en/latest/")]),
    ]
}

/// Steam pages open through its own steam:// links (no keystrokes needed).
pub(super) fn steam(b: &B) -> Vec<AppMenu> {
    vec![
        menu("Edit", cat(vec![b.edit_basic("Ctrl+Y")])),
        menu(
            "View",
            vec![
                open_item("Store", "steam://store"),
                open_item("Library", "steam://open/games"),
                open_item("Downloads", "steam://open/downloads"),
                sep(),
                open_item("Big Picture Mode", "steam://open/bigpicture"),
            ],
        ),
        menu("Friends", vec![open_item("Show Friends List", "steam://open/friends")]),
        window(Vec::new()),
        help(vec![open_item("Steam Support", "https://help.steampowered.com")]),
    ]
}

pub(super) fn obsidian(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New Note", "Ctrl+N"),
        b.k("New Tab", "Ctrl+T"),
        b.k("Open Quick Switcher…", "Ctrl+O"),
        sep(),
        b.k("Close Tab", "Ctrl+W"),
        b.k("Reopen Closed Tab", "Ctrl+Shift+T"),
        b.close_window(),
    ];
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![sep(), b.k("Find…", "Ctrl+F"), b.k("Replace…", "Ctrl+H"), b.k("Search in All Files…", "Ctrl+Shift+F")],
        b.edit_tail(),
    ]);
    let format = vec![b.k("Bold", "Ctrl+B"), b.k("Italic", "Ctrl+I"), sep(), b.k("Insert Link", "Ctrl+K"), b.k("Toggle Checkbox", "Ctrl+L")];
    let view = cat(vec![vec![b.k("Command Palette…", "Ctrl+P"), sep(), b.k("Toggle Reading View", "Ctrl+E"), b.k("Graph View", "Ctrl+G"), sep()], b.zoom()]);
    let go = vec![b.k("Back", "Ctrl+Alt+←"), b.k("Forward", "Ctrl+Alt+→")];
    vec![
        menu("File", file),
        menu("Edit", edit),
        menu("Format", format),
        menu("View", view),
        menu("Go", go),
        window(b.tabs()),
        help(vec![open_item("Obsidian Help", "https://help.obsidian.md")]),
    ]
}

/// Windows 11 Notepad (the classic Notepad has a Win32 menu bar and is mirrored instead).
pub(super) fn notepad(b: &B) -> Vec<AppMenu> {
    let file = vec![
        b.k("New Tab", "Ctrl+N"),
        b.k("New Window", "Ctrl+Shift+N"),
        b.k("Open…", "Ctrl+O"),
        sep(),
        b.k("Close Tab", "Ctrl+W"),
        b.k("Close Window", "Ctrl+Shift+W"),
        b.k("Save", "Ctrl+S"),
        b.k("Save As…", "Ctrl+Shift+S"),
        b.k("Save All", "Ctrl+Alt+S"),
        sep(),
        b.k("Print…", "Ctrl+P"),
    ];
    let edit = cat(vec![
        b.edit_basic("Ctrl+Y"),
        vec![
            b.k("Delete", "Del"),
            sep(),
            b.k("Find…", "Ctrl+F"),
            b.k("Find Next", "F3"),
            b.k("Find Previous", "Shift+F3"),
            b.k("Replace…", "Ctrl+H"),
            b.k("Go To…", "Ctrl+G"),
            sep(),
            b.k("Time/Date", "F5"),
        ],
        b.edit_tail(),
    ]);
    vec![menu("File", file), menu("Edit", edit), menu("View", b.zoom()), window(b.tabs()), help(Vec::new())]
}

pub(super) fn office(b: &B, p: Profile) -> Vec<AppMenu> {
    let name = match p {
        Profile::Word => "Word",
        Profile::Excel => "Excel",
        _ => "PowerPoint",
    };
    let file = vec![
        b.k("New", "Ctrl+N"),
        b.k("Open…", "Ctrl+O"),
        sep(),
        b.k("Close", "Ctrl+W"),
        b.k("Save", "Ctrl+S"),
        b.k("Save As…", "F12"),
        sep(),
        b.k("Print…", "Ctrl+P"),
    ];
    let mut find = vec![sep(), b.k("Find…", "Ctrl+F"), b.k("Replace…", "Ctrl+H")];
    if p != Profile::PowerPoint {
        find.push(b.k("Go To…", "Ctrl+G"));
    }
    let edit = cat(vec![
        vec![b.k("Undo", "Ctrl+Z"), b.k("Redo", "Ctrl+Y"), sep(), b.k("Cut", "Ctrl+X"), b.k("Copy", "Ctrl+C"), b.k("Paste", "Ctrl+V"), b.k("Select All", "Ctrl+A")],
        find,
        b.edit_tail(),
    ]);
    let mut format = Vec::new();
    match p {
        Profile::Word => format.extend([b.k("Font…", "Ctrl+D"), sep()]),
        Profile::Excel => format.extend([b.k("Format Cells…", "Ctrl+1"), sep()]),
        _ => {}
    }
    format.extend([b.k("Bold", "Ctrl+B"), b.k("Italic", "Ctrl+I"), b.k("Underline", "Ctrl+U"), sep(), b.k("Insert Link…", "Ctrl+K")]);
    let mut menus = vec![menu("File", file), menu("Edit", edit), menu("Format", format)];
    if p == Profile::PowerPoint {
        menus.push(menu("Slide Show", vec![b.k("New Slide", "Ctrl+M"), sep(), b.k("Play from Start", "F5"), b.k("Play from Current Slide", "Shift+F5")]));
    }
    menus.push(menu("Tools", vec![b.k("Spelling and Grammar…", "F7")]));
    menus.push(window(Vec::new()));
    menus.push(help(vec![b.k(&format!("{name} Help"), "F1")]));
    menus
}

pub(super) fn github_desktop(b: &B) -> Vec<AppMenu> {
    let file = vec![b.k("New Repository…", "Ctrl+N"), b.k("Add Local Repository…", "Ctrl+O"), b.k("Clone Repository…", "Ctrl+Shift+O")];
    let view = cat(vec![
        vec![b.k("Changes", "Ctrl+1"), b.k("History", "Ctrl+2"), b.k("Repository List", "Ctrl+T"), b.k("Branches List", "Ctrl+B"), sep()],
        b.zoom(),
        vec![sep(), b.k("Enter Full Screen", "F11")],
    ]);
    let repo = vec![
        b.k("Push", "Ctrl+P"),
        b.k("Pull", "Ctrl+Shift+P"),
        sep(),
        b.k("View on GitHub", "Ctrl+Shift+G"),
        b.k("Open in Shell", "Ctrl+`"),
        b.k("Show in File Explorer", "Ctrl+Shift+F"),
        b.k("Open in External Editor", "Ctrl+Shift+A"),
    ];
    let branch = vec![b.k("New Branch…", "Ctrl+Shift+N"), b.k("Merge into Current Branch…", "Ctrl+Shift+M"), sep(), b.k("Create Pull Request", "Ctrl+R")];
    vec![
        menu("File", file),
        menu("Edit", cat(vec![b.edit_basic("Ctrl+Y")])),
        menu("View", view),
        menu("Repository", repo),
        menu("Branch", branch),
        window(Vec::new()),
        help(vec![open_item("GitHub Desktop Help", "https://docs.github.com/desktop")]),
    ]
}
