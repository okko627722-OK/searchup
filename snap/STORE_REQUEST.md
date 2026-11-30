# Publishing SearchUp to the Ubuntu Snap Store

Because SearchUp is a desktop application launcher that enumerates installed `.desktop` entries across `.deb`, Snap, and Flatpak directories and spawns arbitrary user-selected host applications, it is packaged with **`confinement: classic`** on **`base: core24`**.

## Step 1: Register the Snap Name & Export Credentials

1. Sign in with your Ubuntu One account at <https://snapcraft.io/> and register the snap name **`searchup`** (or run `snapcraft login && snapcraft register searchup` on any machine with `snapcraft`).
2. Generate a CI publishing token:
   ```sh
   snapcraft export-login --snaps=searchup --acls package_access,package_push,package_update,package_release snapcraft-credentials.txt
   ```
3. In GitHub (`Settings → Secrets and variables → Actions`), create a repository secret named **`SNAPCRAFT_STORE_CREDENTIALS`** containing the full contents of `snapcraft-credentials.txt`, then delete the local file.
4. Trigger or push to the **`snap`** branch—the `Snap Package` GitHub Actions workflow builds, smoke-tests, and uploads the `.snap` to the Snap Store (`edge` channel).

---

## Step 2: Request Classic Confinement Approval on the Snapcraft Forum

After your first upload, the Snap Store will hold the revision pending manual review for `classic` confinement. Open a new topic at:

- **URL:** <https://forum.snapcraft.io/c/store-requests/19>
- **Title:** `Classic confinement request for searchup`

### Ready-to-Paste Forum Post

```markdown
Hello Snap Store team,

I would like to request **classic confinement** approval for **`searchup`**.

### Project Overview
- **Snap name:** `searchup`
- **Upstream repository:** https://github.com/okko627722-OK/searchup
- **License:** MIT
- **Summary:** A local-first GTK4 desktop and terminal application/file search launcher for Linux (similar in category to application launchers/switchers such as Rofi, Albert, and Ulauncher).

### Why Strict Confinement & Existing Interfaces Are Insufficient
1. **Enumerating and launching arbitrary host applications:** SearchUp's primary purpose is discovering all user-installed applications across `/usr/share/applications`, `/usr/local/share/applications`, `~/.local/share/applications`, `/var/lib/snapd/desktop/applications`, and `/var/lib/flatpak/exports/share/applications`, rendering their icons, and directly launching the selected host binaries (`gio::AppInfo::launch`) in a clean host environment (sanitizing Snap-internal `LD_LIBRARY_PATH` / `GDK_PIXBUF_MODULE_FILE` overrides before spawning children). Under `strict` confinement, the mount namespace and AppArmor profile isolate `/usr/share/applications` to the base snap and prevent executing host applications, and `desktop-launch` is reserved for core desktop shells rather than third-party launchers.
2. **Global shortcut desktop integration:** On GNOME and KDE Plasma, SearchUp inspects conflict bindings and registers a reversible global launcher shortcut (`org.gnome.settings-daemon.plugins.media-keys` / `org.gnome.desktop.wm.keybindings` and `org.kde.kglobalaccel`) pointing to `/snap/bin/searchup --search`.
3. **Interactive terminal launcher (`searchup` / `searchup --tui` / `searchup find`):** Users also invoke `searchup` directly from interactive shells and pipelines across arbitrary working directories and paths on the host filesystem, opening matched files or applications in their default host handlers.

### Packaging & Isolation Details
- Built on `base: core24` with `build-attributes: [enable-patchelf]` so bundled GTK4, SQLite, Poppler, and `libsecret` libraries resolve cleanly inside the snap without relying on host shared libraries.
- Spawned host applications have Snap-specific environment variables stripped/restored via `GAppLaunchContext` so host GTK/GLib binaries never suffer library mismatches.

Thank you for reviewing this request!
```
