import test from "node:test";
import assert from "node:assert/strict";
import { readFileSync, readdirSync, statSync } from "node:fs";
import { join, relative, sep } from "node:path";

const root = process.cwd();
const read = (path) => readFileSync(join(root, path), "utf8");

const LEGACY_PATTERN = /my-music-player|my_music_player|com\.ts\.my|My Music Player|MyMusicPlayer/i;

const ALLOWED_LEGACY_FILES = new Set([
  "src-tauri/src/migration.rs",
  "src-tauri/src/backup.rs",
  "src-tauri/tauri.conf.json",
  "README.md",
  ".github/workflows/release.yml",
  "tests/phase18.test.mjs",
]);

function walk(dir) {
  const results = [];
  for (const entry of readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === ".git" || entry.name === "node_modules" || entry.name === "dist" || entry.name === "target" || entry.name === ".commandcode") {
      continue;
    }
    const full = join(dir, entry.name);
    if (entry.isDirectory()) {
      results.push(...walk(full));
    } else if (entry.isFile()) {
      results.push(relative(root, full).split(sep).join("/"));
    }
  }
  return results;
}

test("Phase 18: project-wide active identity uses music-player / Music Player", () => {
  const pkg = JSON.parse(read("package.json"));
  const lock = JSON.parse(read("package-lock.json"));
  const cargo = read("src-tauri/Cargo.toml");
  const cargoLock = read("src-tauri/Cargo.lock");
  const config = JSON.parse(read("src-tauri/tauri.conf.json"));
  const settings = read("src/components/SettingsPanel.jsx");
  const readme = read("README.md");

  assert.equal(pkg.name, "music-player");
  assert.equal(lock.name, "music-player");
  assert.equal(lock.packages[""].name, "music-player");
  assert.match(cargo, /^name = "music-player"$/m);
  assert.match(cargo, /^name = "music_player_lib"$/m);
  assert.match(cargoLock, /name = "music-player"/);
  assert.equal(config.productName, "Music Player");
  assert.equal(config.app.windows[0].title, "Music Player");
  assert.equal(config.identifier, "com.ts.music-player");
  assert.equal(config.bundle.linux.deb.depends.includes("libasound2"), true);
  assert.match(settings, /const APP_IDENTIFIER = "com\.ts\.music-player";/);
  assert.match(readme, /com\.ts\.music-player/);
  assert.match(readme, /Name=Music Player/);
  assert.match(readme, /Exec=music-player/);
  assert.match(readme, /Icon=music-player/);
  assert.match(readme, /StartupWMClass=music-player/);
  assert.match(readme, /music-player\.desktop/);
});

test("Phase 18: global legacy identity audit allows only documented compatibility references", () => {
  const offenders = [];
  for (const file of walk(root)) {
    if (ALLOWED_LEGACY_FILES.has(file)) continue;
    if (statSync(join(root, file)).size > 5 * 1024 * 1024) continue;
    if (LEGACY_PATTERN.test(readFileSync(join(root, file), "utf8"))) {
      offenders.push(file);
    }
  }
  assert.deepEqual(offenders, [], `unexpected legacy identity references: ${offenders.join(", ")}`);

  // Active desktop/branding/package identity must not contain the legacy name.
  for (const file of [
    "scripts/normalize-desktop-entry.sh",
    "scripts/normalize-appimage-appdir.sh",
    "scripts/prepare-deb.sh",
    "scripts/prepare-appimage.sh",
    "src-tauri/src/lib.rs",
    "src-tauri/src/main.rs",
  ]) {
    assert.doesNotMatch(read(file), LEGACY_PATTERN, file);
  }
});

test("Phase 18: one-time data migration is implemented and isolated", () => {
  const migration = read("src-tauri/src/migration.rs");
  const lib = read("src-tauri/src/lib.rs");
  assert.match(migration, /const LEGACY_APP_IDENTIFIER: &str = "com\.ts\.my-music-player";/);
  assert.match(migration, /pub fn prepare_app_data/);
  assert.match(migration, /MigrationOutcome::NotNeeded/);
  assert.match(migration, /MigrationOutcome::Migrated/);
  assert.match(migration, /MigrationOutcome::AlreadyMigrated/);
  assert.match(migration, /MigrationOutcome::Conflict/);
  assert.match(migration, /MIGRATION_MARKER_NAME/);
  assert.match(migration, /CONFLICT_REPORT_NAME/);
  assert.match(migration, /cleanup_stale_staging/);
  assert.match(migration, /validate_restorable_database/);
  assert.match(migration, /copy_tree/);
  assert.match(lib, /mod migration;/);
  assert.match(lib, /migration::prepare_app_data\(&data_dir\)/);

  // Migration tests cover positive path, conflict protection, interruption, and integrity.
  for (const name of [
    "migrates_legacy_data_without_touching_legacy_directory",
    "protects_existing_new_directory_and_writes_diagnostic",
    "cleans_interrupted_staging_and_completes_migration",
    "aborts_safely_on_corrupt_legacy_database",
    "aborts_safely_when_legacy_database_is_missing",
    "runtime_cache_entries_do_not_block_migration",
  ]) {
    assert.ok(migration.includes(`fn ${name}()`), `missing migration test: ${name}`);
  }
  assert.match(migration, /RUNTIME_CACHE_ENTRIES/);
  assert.match(migration, /fn has_application_entries/);
  assert.match(migration, /fn clear_runtime_cache_entries/);
});

test("Phase 18: new backups use music-player-backup while legacy backups stay restorable", () => {
  const backup = read("src-tauri/src/backup.rs");
  assert.match(backup, /const BACKUP_FORMAT_NAME: &str = "music-player-backup";/);
  assert.match(backup, /const LEGACY_BACKUP_FORMAT_NAME: &str = "my-music-player-backup";/);
  assert.match(backup, /fn is_supported_backup_format/);
  assert.match(backup, /format == BACKUP_FORMAT_NAME \|\| format == LEGACY_BACKUP_FORMAT_NAME/);
  assert.match(backup, /fn write_backup_archive_with_format/);
  assert.match(backup, /fn new_backup_creation_and_legacy_backup_restoration_are_supported/);
  assert.match(backup, /fn legacy_format_backup_restores_with_safety_backup_and_new_backups_use_new_format/);
  assert.match(backup, /fn validate_manifest/);
  assert.match(backup, /Library::validate_restorable_database/);
  assert.match(backup, /pre-restore-/);

  const phase8 = read("tests/phase8.test.mjs");
  assert.match(phase8, /"music-player-backup"/);
});

test("Phase 18: Debian package declares safe replacement of the legacy package", () => {
  const config = JSON.parse(read("src-tauri/tauri.conf.json"));
  assert.deepEqual(config.bundle.linux.deb.conflicts, ["my-music-player"]);
  assert.deepEqual(config.bundle.linux.deb.replaces, ["my-music-player"]);

  const debScript = read("scripts/prepare-deb.sh");
  assert.match(debScript, /usr\/share\/applications\/music-player\.desktop/);
  assert.match(debScript, /usr\/share\/applications\/Music Player\.desktop/);

  const workflow = read(".github/workflows/release.yml");
  assert.match(workflow, /test "\$\(dpkg-deb -f "\$DEB" Package\)" = "music-player"/);
  assert.match(workflow, /dpkg-deb -f "\$DEB" Conflicts \| grep -F 'my-music-player'/);
  assert.match(workflow, /dpkg-deb -f "\$DEB" Replaces \| grep -F 'my-music-player'/);
  assert.match(workflow, /dpkg-deb --contents "\$DEB" \| grep -F 'usr\/bin\/music-player'/);
  assert.match(workflow, /SHA256SUMS-linux\.txt/);
  assert.match(workflow, /NO_STRIP/);
  assert.match(workflow, /APPIMAGE_EXTRACT_AND_RUN/);
});

test("Phase 18: desktop integration and AppImage symlinks use the new identity", () => {
  const desktop = read("scripts/normalize-desktop-entry.sh");
  assert.match(desktop, /target_file="\$applications_dir\/music-player\.desktop"/);
  assert.match(desktop, /"Exec=music-player"/);
  assert.match(desktop, /"Icon=music-player"/);
  assert.match(desktop, /"StartupWMClass=music-player"/);
  assert.match(desktop, /"Name=Music Player"/);

  const appdir = read("scripts/normalize-appimage-appdir.sh");
  assert.match(appdir, /usr\/share\/applications\/music-player\.desktop/);
  assert.match(appdir, /ln -sfn "usr\/share\/applications\/music-player\.desktop" "\$appdir\/music-player\.desktop"/);
  assert.match(appdir, /usr\/share\/icons\/hicolor\/\$\{size\}x\$\{size\}\/apps\/music-player\.png/);
  assert.match(appdir, /ln -sfn "\$icon_rel" "\$appdir\/music-player\.png"/);
  assert.match(appdir, /ln -sfn "music-player\.png" "\$appdir\/\.DirIcon"/);

  const workflow = read(".github/workflows/release.yml");
  assert.match(workflow, /Music Player\.AppDir\/music-player\.desktop/);
  assert.match(workflow, /\.DirIcon"\)" = "music-player\.png"/);
  assert.match(workflow, /hicolor\/512x512\/apps\/music-player\.png/);
});
