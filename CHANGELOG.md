# Changelog

Notable changes to cleaner. Add entries under "Unreleased" with your change.
Each merge to main that changes the program is released automatically: the
"Unreleased" section becomes that version's heading (`## v0.4.0 - …`) and is
published as its release notes.

## Unreleased

## v0.7.1 - 2026-12-09

### Fixed

- A `[[user_rules]]` folder outside your home no longer offers another
  user's files for "Delete with admin rights". A rule on `/storage` listed
  root's 16 GB `/storage/swapfile` there, and root's `rm` was refused only
  because the swap was on. Such files stay skipped with their reason, and
  admin rows for user rules in older plans are refused. Root's `rm` also
  refuses any swap file, active (`/proc/swaps`) or configured
  (`/etc/fstab`), and any folder holding one.
- Admin-rights deletes log the size measured at scan time, so `cleaner
  stats` counts them. They logged 0 bytes before.
- Ticking a large-and-old folder and an entry inside it no longer counts the
  inner one twice in the Delete total, `cleaner show` and `apply`. Apply now
  deletes the outer folder first. Before, the inner entry went first, which
  changed the outer folder, so it was skipped as "changed since plan".

## v0.7.0 - 2026-12-09

### Added

- Clean worktrees whose branch isn't merged, but whose every commit is
  already on a remote, are now listed once idle (`[worktrees] idle_days`).
  They are never pre-selected: tick them by hand. `git worktree remove`
  keeps the branch, so no commit is lost.

## v0.6.0 - 2026-12-02

### Changed

- Browser and Electron caches (Chrome, Claude, Teams, …) are no longer
  pre-selected: they are listed for you to tick. Set
  `[app_caches] preselect = true`, or turn on "Pre-select in new plans" in
  Settings, to have new plans tick them again.

## v0.5.0 - 2026-12-02

### Changed

- "Large and old" rows can now be deleted: tick each one by hand in the
  window or `cleaner review`. They are never pre-selected, and Select all,
  Select older than and the terminal review's `a` pass them by. The
  confirmation names each one. A folder that is itself a git repository
  stays report only, and an item with a repository anywhere inside is
  skipped at apply time. The scan toast, "found so far" and the "All" chip
  no longer count them, as they overlap other entries.

## v0.4.3 - 2026-12-02

### Fixed

- "Delete with admin rights" no longer reports every pkexec refusal as
  "cancelled or not authorized". It now says when no polkit agent serves the
  window's login session, and the result dialog shows the `sudo rm` (and
  `git worktree prune`) commands to copy into a terminal. A failed
  authentication shows pkexec's own message, also when the window was
  started from a terminal (pkexec no longer inherits it).

## v0.4.2 - 2026-12-02

### Fixed
- "Delete with admin rights" asks through the desktop's polkit dialog even
  when the window was started from a terminal. Before, pkexec put its
  password or security-key prompt on that terminal, unseen, and failed with
  "Not authorized".

## v0.4.1 - 2026-12-02

### Fixed
- Finished git worktrees holding files owned by another user (root's
  `github-runner/*.zip` after a `sudo terraform` run) are skipped with the
  reason and listed under "Needs admin rights", instead of being offered
  and then failing with "Directory not empty" on every run. Deleting them
  with admin rights then runs `git worktree prune` in their repo as you,
  and `cleaner show` prints that command after the `sudo rm` line.

## v0.4.0 - 2026-12-02

### Added
- Folders skipped because another user owns files in them (root's
  `.terragrunt-cache` from `sudo terragrunt`, a container's build output) are
  listed under "Needs admin rights". `cleaner show` prints the `sudo rm`
  command for them; the window's "Delete N with admin rights…" button deletes
  them with one `pkexec rm -rf --one-file-system` prompt, after checking each
  path again, and logs each one.

### Changed
- The window's review page is one list across all categories, biggest first,
  with items under 10 MiB folded into a single line at the end. Each row
  shows its category, real path and how long since it was last touched.
  Search (names and paths) and category buttons narrow the list, and Clean
  acts only on the ticked items they show. "Select all shown" replaces the
  per-category select-all. Long plans scroll smoothly: only the rows on
  screen are built.
- A "Select older than" menu ticks exactly the shown items last touched
  30 days, 90 days, 6 months or a year ago or more, and unticks the rest
  shown. Items with no known age are never ticked by it. A custom period
  (days, weeks, months or years) can be typed in as well.
- Category buttons show each category's size instead of its item count,
  and wrap onto more lines instead of running off the edge.
- Project artifact rows in the window are titled by their git repository,
  named from its `origin` remote (else its folder name), then the
  project's path in it (`frank · ui/portal`; in a linked worktree, its
  branch first), or by the folder name outside a repo, with its path shown
  once below, followed by how many artifact folders it holds. CACHEDIR.TAG
  folders are titled the same way inside a repo
  (`ask · agent-reports/.ruff_cache`), else `parent/name`. Worktree rows are
  titled `repo · branch` instead of their full path.
- The window's Clean confirmation lists the five biggest ticked items,
  with their sizes, and how many more there are.
- The Age sort places worktrees by their last change, in the terminal view
  too, instead of putting them all at the end.
- The GUI now needs libadwaita 1.7 or newer (was 1.6): Debian 13,
  Ubuntu 25.04, Fedora 42 or later.

### Fixed
- Build artifacts and `CACHEDIR.TAG` caches holding files owned by another
  user (root after `sudo terragrunt`, a rootless container's uid) or
  unreadable folders are skipped with the reason, like every other
  category, instead of being offered and then failing to delete on every
  run.

## v0.3.3 - 2026-12-01

### Changed
- The scan reads folders on several threads at once (disk index, artifacts,
  worktrees, Nix links, toolchain pins, cache stores), so it waits on the
  disk far less: a full scan took about a quarter of the time in testing.
  Plans are unchanged: the same entries, in the same order.

## v0.3.2 - 2026-11-25

### Added
- `cleaner apply` and `cleaner review` show each item as it is applied on
  stderr, with a live elapsed time in a terminal, so a long step such as Nix
  garbage collection no longer looks stuck.

## v0.3.1 - 2026-11-25

### Added
- Scan feedback in the window: under the progress bar, a live "1,240 folders
  checked · 3.1 GiB found so far" line, and when the scan finishes, a "Scan
  done: … in N items, … pre-selected" notice with a Review button.

## v0.3.0 - 2026-11-25

### Added
- **AI models**: Hugging Face hub repos, Ollama models and LM Studio models,
  one row each with its size, never pre-selected. Honours `HF_HUB_CACHE`,
  `HF_HOME` and `OLLAMA_MODELS` (for timer runs, set them in
  `~/.config/environment.d/`). Ollama blobs shared with another model are
  always kept.
- **Old IDE versions**: JetBrains cache and data dirs for versions older than
  the newest you have (settings in `~/.config/JetBrains` are never touched),
  and VS Code / VSCodium extension versions older than the newest that no
  `extensions.json` uses.
- **Toolchains and runtimes**: rustup toolchains, nvm Node versions and pyenv
  Pythons other than the default, the newest and those pinned by a project;
  the conda package cache; Flatpak runtimes no installed app needs. rustup,
  Flatpak and conda removals go through the tool, and what a tool still uses
  is checked again at apply time.
- `[ai_models]`, `[ide_versions]` and `[toolchains]` config sections, with a
  switch per source, and matching Settings groups.
- **`cleaner review [PLAN]`**: review a plan in the terminal, for servers and
  SSH sessions. Tick entries with space (`a` toggles a category), sort with
  `s`, filter by title with `/`, and press Enter, then `y`, to delete. With a
  filter on, only the ticked entries it shows are applied. Leaving without
  deleting (`q`, Esc) exits 1, like answering no to `cleaner apply`. It
  applies through the same checks as `cleaner apply` and the window;
  report-only and skipped rows can't be ticked. Needs a TTY.
- **`cleaner explain <PATH> [--plan ID] [--json]`**: says why a path is or
  isn't in the plan: the entry, category, size, reason, pre-selection and the
  rule that matched; the item that contains it; its skip reason; or, checked
  live without changing anything, the first reason it isn't planned
  (protected, tracked in git, another filesystem, missing project marker, too
  young, category disabled, no rule matches). Never follows a final symlink.
- **`cleaner stats [--json] [--since YYYY-MM-DD]`**: space freed all time,
  this year and in the last 30 days, run count, biggest run and top
  categories. Each run keeps both its measured figure (filesystem free space
  before and after) and its estimate (sum of deleted item sizes); the text
  headline is measured and shows the estimate too when they are more than
  20% apart, and `--json` carries both per run (`per_run`) and in each total.
- Dashboard card: "Freed: … all time · … this year".
- **Holding area (opt-in).** With `[hold] enabled = true` (or Settings →
  Holding area), apply moves files and folders into
  `~/.local/share/cleaner/hold` instead of deleting them, by a
  same-filesystem rename only (never a copy, never over anything).
  `cleaner hold list`, `cleaner hold restore <id|path>` and
  `cleaner hold purge [--all]` manage it. Held items free no space until
  purged, `days` (default 7) after holding, at the start of a later apply
  (never by the timer). Docker objects, Nix generations and tool commands are
  never held, and the confirmation says which items will be held, skipped or
  deleted for good. Items on another filesystem than the holding area are
  skipped, not deleted. There's no GUI page for held items yet, and
  `status` and the history don't count them. Off by default.

### Changed
- The run log gains one line per run that deleted something:
  `{"kind":"run","time":…,"run_id":…,"freed_by_fs":[{"fs":…,"bytes":…}]}`,
  the measured free-space change per filesystem. Older versions and
  `cleaner log` skip it. Runs logged before this release count as estimates.
- Held and purged entries are logged too (`held`, `restored`, and `deleted`
  under the `hold` category for purges).
- The holding area is a protected path: no scan offers it, and
  `cleaner explain` reports it as protected.

### Fixed
- `cleaner explain` knows the rustup, Docker and Flatpak objects, and the
  review's confirmation (window and terminal) says what holding will do
  instead of claiming nothing can be undone.

## v0.2.0 - 2026-11-25

### Added
- **home-manager module.** The flake exports `homeManagerModules.default`:
  `services.cleaner = { enable = true; nightlyAt = "03:00"; lowSpaceEvery = "10min"; }`
  installs the package and declares the nightly and low-space timers, so they
  follow every rebuild (`lowSpaceEvery = null` turns the low-space check off).
- **Sort the review.** Rows in each category now sort largest first. The GUI
  review header has a Sort by picker (Size / Name / Age), remembered between
  runs, and `cleaner show` takes `--sort size|name|age`. Age sorts least
  recently used first, using the project's last edit or commit for artifacts.
- **An icon.** `cleaner timer install` writes the app icon to
  `~/.local/share/icons/hicolor/scalable/apps/` next to the `.desktop` file
  (`uninstall` removes it), the Nix package ships both, and the GUI window
  uses it.

### Changed
- Paths under your home show as `~/…` everywhere in `cleaner show`, `apply`
  and the GUI, including cache and Trash entries. The plan file still stores
  absolute paths.
- Counts read correctly in the singular: "1 item", "1 day", "1 cache dir".
- When the nightly timer units are managed by Nix (symlinks into the store),
  `cleaner timer install` and `uninstall` refuse to touch them,
  `cleaner timer status` says "managed by Nix", settings saves write no units,
  and the GUI greys out the timer rows.
- The Nix package's wrapper sets `CLEANER_EXE`, so timer units and the
  notification's GUI launch keep the wrapper's GTK environment.
- Older plan files still load (the new `last_active` field is optional).

### Docs and project
- A new look: logo, palette and a rebuilt site at
  <https://jj-scoll.github.io/cleaner/>.
- README: recorded demo, GUI screenshots, CI badge and a flow diagram that
  renders in the GitHub app.
- CONTRIBUTING, a security policy with private vulnerability reporting, issue
  forms and a pull request template.

## v0.1.0 - 2026-11-11

The first public release. See the
[release notes](https://github.com/jj-scoll/cleaner/releases/tag/v0.1.0).
