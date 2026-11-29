# SearchUp implementation plan

## 1. Rust core and local search

- Use a single GTK4 application and a SQLite FTS5 index.
- Search installed applications, filenames, and supported document contents. Keep indexing and searches off the GTK thread.
- Watch configured folders for changes. Batch updates, reconcile on startup, and let workers sleep when there is no work.
- Support calculations, unit conversions, opening files and apps, copying text, and revealing files in the file manager.

## 2. Desktop setup and search window

- Build a Settings window for shortcut capture, indexed folders, start at login, and provider connections. Closing Settings keeps the background service running. **Quit SearchUp** stops it.
- Use Super+Space as the suggested shortcut and support a custom combination. On GNOME, show conflicts before replacing a binding and preserve the previous binding for removal.
- Keep the search window ready to open and focus the query field immediately. Show local app and file results first and provide an optional preview.
- Verify repeat activation, launch and reveal actions, shortcut changes, and removal on the Ubuntu GNOME Wayland session.

## 3. Online results and AI

- Search the current query when the user chooses **Search Web**. Render web results below local results and keep the current selection stable.
- Add an explicit **Ask AI** action. Integrate ChatGPT through official plan sign-in and Claude and Gemini through API keys. Keep credentials in the desktop keyring.
- Send the submitted query to the selected provider. Ask before adding local file contents. Keep network activity tied to a visible search or user request.
- Verify offline behavior, query changes during a request, stale results, keyring access, provider errors, and rate limits.

## 4. Performance and release checks

- Target under 100 ms from a warm shortcut invocation to a focused input on the development machine. Measure cold startup separately.
- Measure local query latency against a populated index and check that indexing stays off the UI thread.
- Observe background CPU and memory after indexing. Check for needless wakeups, network traffic, and full rescans.
- Document dependencies, install and uninstall steps, indexing limits, and supported desktop environments.
