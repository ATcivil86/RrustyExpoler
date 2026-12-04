# File-pane backgrounds

The Appearance page has a **Folder background** section, separate from the existing
whole-window background. Choose a single static picture or an image directory.
The feature is off by default. Each pane picks its own image on navigation; repainting
does not pick another image. File dialogs have a separate opt-in switch.

Automatic size is on by default: small images keep their original dimensions and
large images fit inside the pane. Disable it to use the custom bounding-box size.

Positions use the ExplorerBgTool convention: 0 top-left, 1 top-right, 2 bottom-left,
3 bottom-right, 4 center, 5 stretch, 6 cover. Corner and center modes fit the image
inside the configured bounding box without changing its aspect ratio.

Image folders can be added repeatedly in Appearance. Each source has a remove button.
Subfolder discovery is enabled by default and can be switched off. Folder-specific
rules can be added in the same section: choose a target folder, then its picture.
New rules apply to descendants; the switch beside each rule controls inheritance.
Advanced rules and image libraries can also be added to the settings TOML:

```toml
[folder_background]
enabled = true
source = 'C:\Pictures\Backgrounds'
random = true
sources = ['D:\Pictures\Backgrounds']
recursive = true
position = 3
opacity = 0.31
width = 400
height = 600
margin = 12
in_dialogs = false

[[folder_background.rules]]
folder = 'C:\Projects'
source = 'C:\Pictures\projects.png'
descendants = true
```

The longest matching directory rule wins. Paths are matched case-insensitively,
on directory boundaries. A rule without `descendants` applies only to that folder.
Sources can be single images or directories. Recursive discovery skips symbolic links
and junctions, limits depth to 64 and visited entries to 100,000;
at most 4096 PNG, JPEG, WebP or BMP candidates are considered. Missing sources produce
no picture. No pictures are bundled, and no Explorer extension or administrator
permission is required. These rules affect rustyfiles only, not Windows Explorer.

The effect and position numbering are inspired by
[Maplespe/explorerTool](https://github.com/Maplespe/explorerTool) (MIT).
The implementation uses native GPUI elements, not its DLL or Windows API hooks.
