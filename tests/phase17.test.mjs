import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import {
  chmodSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  readdirSync,
  readlinkSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, relative } from "node:path";

const root = process.cwd();
const read = (path) => readFileSync(join(root, path), "utf8");
const readBytes = (path) => readFileSync(join(root, path));

const desktopEntry = [
  "[Desktop Entry]",
  "Categories=AudioVideo;Audio;Music;",
  "Comment=Local lossless FLAC and WAV music player",
  "Exec=music-player",
  "StartupWMClass=music-player",
  "Icon=music-player",
  "Name=Music Player",
  "Terminal=false",
  "Type=Application",
  "",
].join("\n");

const iconLayout = [
  ["icons/16x16.png", "16x16", 16],
  ["icons/24x24.png", "24x24", 24],
  ["icons/32x32.png", "32x32", 32],
  ["icons/48x48.png", "48x48", 48],
  ["icons/64x64.png", "64x64", 64],
  ["icons/128x128.png", "128x128", 128],
  ["icons/128x128@2x.png", "256x256@2", 256],
  ["icons/256x256.png", "256x256", 256],
  ["icons/icon.png", "512x512", 512],
];

function parsePngSize(buffer) {
  assert.equal(buffer.subarray(0, 8).toString("hex"), "89504e470d0a1a0a");
  return {
    width: buffer.readUInt32BE(16),
    height: buffer.readUInt32BE(20),
  };
}

function writeIcons(appDir) {
  for (const [source, directory, size] of iconLayout) {
    const targetDir = join(appDir, "usr/share/icons/hicolor", directory, "apps");
    mkdirSync(targetDir, { recursive: true });
    const target = join(targetDir, "music-player.png");
    copyFileSync(join(root, "src-tauri", source), target);
    const parsed = parsePngSize(readFileSync(target));
    assert.equal(parsed.width, size);
    assert.equal(parsed.height, size);
  }
}

function listFiles(base, current = base) {
  const results = [];
  for (const entry of readdirSync(current, { withFileTypes: true })) {
    const full = join(current, entry.name);
    if (entry.isDirectory()) {
      results.push(...listFiles(base, full));
    } else if (entry.isFile()) {
      results.push(relative(base, full).split("\\").join("/"));
    }
  }
  return results.sort();
}

function md5File(path) {
  return createHash("md5").update(readFileSync(path)).digest("hex");
}

function writeMd5sums(dataDir, controlDir) {
  const lines = listFiles(dataDir).map(
    (relativePath) =>
      `${md5File(join(dataDir, relativePath))}  ${relativePath}`,
  );
  writeFileSync(join(controlDir, "md5sums"), `${lines.join("\n")}\n`);
  return lines;
}

function dpkgDebExecutable() {
  const candidate = process.env.DPKG_DEB_BIN || "dpkg-deb";
  try {
    execFileSync(candidate, ["--version"], { stdio: "ignore" });
    return candidate;
  } catch {
    return null;
  }
}

function verifyWithDpkgDeb(
  debPath,
  temp,
  controlContent,
  controlMetadata,
  expectedDataFiles,
) {
  const dpkgDeb = dpkgDebExecutable();
  if (!dpkgDeb) return;

  const info = execFileSync(dpkgDeb, ["--info", debPath], { encoding: "utf8" });
  assert.match(info, /^ new Debian package, version 2\.0\./m);
  const infoLines = info.split("\n").map((line) => line.trim());
  for (const line of controlContent.trim().split("\n")) {
    assert.ok(infoLines.includes(line), `dpkg-deb --info missing control line: ${line}`);
  }
  const infoMembers = new Set(
    info
      .split("\n")
      .map((line) => line.match(/^\s+\d+ bytes,\s+\d+ lines\s+(?:\*\s+)?(\S+)/)?.[1])
      .filter(Boolean),
  );
  for (const name of ["md5sums", ...Object.keys(controlMetadata)]) {
    assert.ok(infoMembers.has(name), `dpkg-deb --info missing ${name}`);
  }

  const contents = execFileSync(dpkgDeb, ["--contents", debPath], {
    encoding: "utf8",
  });
  for (const path of expectedDataFiles) {
    assert.ok(
      contents.split("\n").some((line) => line.trimEnd().endsWith(path)),
      `dpkg-deb --contents missing ${path}`,
    );
  }
  assert.ok(!contents.includes("usr/share/applications/Music Player.desktop"));

  const controlOut = join(temp, "dpkg-control");
  execFileSync(dpkgDeb, ["--control", debPath, controlOut]);
  assert.equal(readFileSync(join(controlOut, "control"), "utf8"), controlContent);
  for (const [name, { content, mode }] of Object.entries(controlMetadata)) {
    const path = join(controlOut, name);
    assert.ok(existsSync(path), `dpkg-deb --control missing ${name}`);
    assert.equal(readFileSync(path, "utf8"), content, name);
    assert.equal(statSync(path).mode & 0o777, mode, `${name} mode`);
  }
  const controlMd5sums = readFileSync(join(controlOut, "md5sums"), "utf8");
  const controlDataDir = join(temp, "verify-data");
  execFileSync(dpkgDeb, ["--extract", debPath, controlDataDir]);
  assert.equal(
    controlMd5sums.trim().split("\n").length,
    expectedDataFiles.length,
  );
  execFileSync("md5sum", ["-c", join(controlOut, "md5sums")], {
    cwd: controlDataDir,
    stdio: "ignore",
  });
}

test("Linux dialog configuration uses XDG portal and parents all picker commands", () => {
  const cargo = read("src-tauri/Cargo.toml");
  assert.match(
    cargo,
    /tauri-plugin-dialog\s*=\s*\{\s*version\s*=\s*"2",\s*default-features\s*=\s*false,\s*features\s*=\s*\["xdg-portal"\]\s*\}/,
  );
  assert.doesNotMatch(cargo, /features\s*=\s*\["gtk3"\]/);

  const commands = read("src-tauri/src/commands.rs");
  assert.match(commands, /fn pick_music_folder_blocking\(window: Window\)/);
  for (const command of [
    "pick_music_folder",
    "pick_lyrics_file",
    "create_app_backup",
    "pick_app_backup",
  ]) {
    assert.match(
      commands,
      new RegExp(`pub async fn ${command}\\(window: Window\\)`),
      `${command} must accept the active window`,
    );
  }
  assert.equal((commands.match(/\.set_parent\(&window\)/g) ?? []).length, 4);
  assert.match(commands, /set_title\("Select music folders"\)/);
  assert.match(commands, /add_filter\("Lyrics", &\["lrc", "txt"\]\)/);
  assert.match(commands, /set_title\("Save application backup"\)/);
  assert.match(commands, /add_filter\("Music Player backup", &\["mmpbackup"\]\)/);
  assert.match(commands, /set_file_name\(&default_backup_file_name\(\)\)/);
  assert.match(commands, /set_title\("Choose application backup to restore"\)/);
  assert.match(commands, /blocking_pick_folders\(\)/);
  assert.match(commands, /blocking_pick_file\(\)/);
  assert.match(commands, /blocking_save_file\(\)/);
});

test("application identity and app-data location remain unchanged", () => {
  const pkg = JSON.parse(read("package.json"));
  const config = JSON.parse(read("src-tauri/tauri.conf.json"));
  const cargo = read("src-tauri/Cargo.toml");
  const library = read("src-tauri/src/library.rs");
  const lib = read("src-tauri/src/lib.rs");

  assert.equal(pkg.name, "music-player");
  assert.equal(config.productName, "Music Player");
  assert.equal(config.identifier, "com.ts.music-player");
  assert.equal(config.app.windows[0].title, "Music Player");
  assert.notEqual(config.app.enableGTKAppId, true);
  assert.match(cargo, /^name = "music-player"$/m);
  assert.match(library, /app\s*\.path\(\)\s*\.app_data_dir\(\)/);
  assert.match(lib, /Library::new\(app\.handle\(\)\)/);
});

test("AppImage normalization sets desktop filename, root symlink, and high-resolution DirIcon", (t) => {
  const temp = mkdtempSync(join(tmpdir(), "mp-appdir-"));
  t.after(() => rmSync(temp, { recursive: true, force: true }));

  const appDir = join(temp, "Music Player.AppDir");
  const applicationsDir = join(appDir, "usr/share/applications");
  mkdirSync(applicationsDir, { recursive: true });
  writeFileSync(join(applicationsDir, "Music Player.desktop"), desktopEntry);
  writeIcons(appDir);
  copyFileSync(
    join(root, "src-tauri/icons/icon.png"),
    join(appDir, "Music Player.png"),
  );
  symlinkSync(
    "usr/share/applications/Music Player.desktop",
    join(appDir, "Music Player.desktop"),
  );
  symlinkSync(
    "usr/share/icons/hicolor/16x16/apps/music-player.png",
    join(appDir, "music-player.png"),
  );
  symlinkSync("music-player.png", join(appDir, ".DirIcon"));

  execFileSync(join(root, "scripts/normalize-appimage-appdir.sh"), [appDir]);

  const desktopPath = join(applicationsDir, "music-player.desktop");
  assert.ok(existsSync(desktopPath));
  assert.ok(!existsSync(join(applicationsDir, "Music Player.desktop")));
  const normalized = readFileSync(desktopPath, "utf8");
  for (const line of [
    "Name=Music Player",
    "Exec=music-player",
    "Icon=music-player",
    "StartupWMClass=music-player",
  ]) {
    assert.ok(normalized.includes(`${line}\n`), `missing ${line}`);
  }

  assert.deepEqual(
    readdirSync(appDir).filter((name) => name.endsWith(".desktop")),
    ["music-player.desktop"],
  );
  assert.equal(
    readlinkSync(join(appDir, "music-player.desktop")),
    "usr/share/applications/music-player.desktop",
  );
  assert.equal(readlinkSync(join(appDir, ".DirIcon")), "music-player.png");
  assert.equal(
    readlinkSync(join(appDir, "music-player.png")),
    "usr/share/icons/hicolor/512x512/apps/music-player.png",
  );
  const dirIconSize = parsePngSize(readFileSync(join(appDir, ".DirIcon")));
  assert.equal(dirIconSize.width, 512);
  assert.equal(dirIconSize.height, 512);

  for (const [, directory, size] of iconLayout) {
    const iconPath = join(
      appDir,
      "usr/share/icons/hicolor",
      directory,
      "apps/music-player.png",
    );
    assert.ok(existsSync(iconPath), `missing icon ${directory}`);
    const parsed = parsePngSize(readFileSync(iconPath));
    assert.equal(parsed.width, size);
    assert.equal(parsed.height, size);
  }
});

test(
  "Debian normalization renames desktop entry, preserves metadata, and rebuilds valid md5sums",
  { skip: process.platform !== "linux" },
  (t) => {
    const temp = mkdtempSync(join(tmpdir(), "mp-deb-"));
    t.after(() => rmSync(temp, { recursive: true, force: true }));

    const dataDir = join(temp, "data");
    const controlDir = join(temp, "control");
    const applicationsDir = join(dataDir, "usr/share/applications");
    mkdirSync(applicationsDir, { recursive: true });
    mkdirSync(join(dataDir, "usr/bin"), { recursive: true });
    mkdirSync(controlDir, { recursive: true });
    writeFileSync(join(applicationsDir, "Music Player.desktop"), desktopEntry);
    writeFileSync(join(dataDir, "usr/bin/music-player"), "test-binary\n");
    mkdirSync(join(dataDir, "usr/share/music-player"), { recursive: true });
    writeFileSync(
      join(dataDir, "usr/share/music-player/extra data.txt"),
      "extra data\n",
    );
    writeIcons(dataDir);

    const controlContent = [
      "Package: music-player",
      "Version: 0.1.1",
      "Architecture: amd64",
      "Installed-Size: 1",
      "Maintainer: Music Player Contributors",
      "Depends: libasound2, libwebkit2gtk-4.1-0, libgtk-3-0",
      "Description: Local lossless FLAC and WAV music player",
      "",
    ].join("\n");
    writeFileSync(join(controlDir, "control"), controlContent);
    writeMd5sums(dataDir, controlDir);

    const controlMetadata = {
      postinst: { content: "#!/bin/sh\nexit 0\n", mode: 0o755 },
      postrm: { content: "#!/bin/sh\n# postrm preserved\n", mode: 0o755 },
      preinst: { content: "#!/bin/sh\n# preinst preserved\n", mode: 0o755 },
      prerm: { content: "#!/bin/sh\n# prerm preserved\n", mode: 0o755 },
      conffiles: { content: "/etc/music-player.conf\n", mode: 0o644 },
      triggers: {
        content: "interest-noawait /usr/share/icons/hicolor\n",
        mode: 0o644,
      },
      shlibs: {
        content: "libmusic-player 1 music-player (>= 0.1.1)\n",
        mode: 0o644,
      },
      symbols: {
        content: "libmusic-player.so.1 music-player #MINVER#\n",
        mode: 0o644,
      },
      "extra-metadata": {
        content: "custom control metadata preserved\n",
        mode: 0o640,
      },
    };
    for (const [name, { content, mode }] of Object.entries(controlMetadata)) {
      const path = join(controlDir, name);
      writeFileSync(path, content);
      chmodSync(path, mode);
    }
    const controlFiles = [
      "control",
      "md5sums",
      ...Object.keys(controlMetadata),
    ];

    writeFileSync(join(temp, "debian-binary"), "2.0\n");

    execFileSync("tar", [
      "-czf",
      "data.tar.gz",
      "--owner=0",
      "--group=0",
      "--numeric-owner",
      "-C",
      dataDir,
      "usr",
    ], { cwd: temp });
    execFileSync("tar", [
      "-czf",
      "control.tar.gz",
      "--owner=0",
      "--group=0",
      "--numeric-owner",
      "-C",
      controlDir,
      ...controlFiles,
    ], { cwd: temp });
    const fixtureDeb = join(temp, "fixture.deb");
    execFileSync("ar", [
      "rc",
      fixtureDeb,
      "debian-binary",
      "control.tar.gz",
      "data.tar.gz",
    ], { cwd: temp });

    const outputDeb = join(temp, "normalized.deb");
    execFileSync(join(root, "scripts/prepare-deb.sh"), [fixtureDeb, outputDeb]);

    assert.ok(existsSync(outputDeb));
    assert.ok(readFileSync(outputDeb).subarray(0, 8).toString() === "!<arch>\n");

    const extractDir = join(temp, "extracted");
    mkdirSync(extractDir);
    execFileSync("ar", ["x", outputDeb], { cwd: extractDir });
    assert.equal(
      readFileSync(join(extractDir, "debian-binary"), "utf8"),
      "2.0\n",
    );
    execFileSync("tar", ["-xzf", "control.tar.gz"], { cwd: extractDir });
    execFileSync("tar", ["-xzf", "data.tar.gz"], { cwd: extractDir });

    assert.equal(
      readFileSync(join(extractDir, "control"), "utf8"),
      controlContent,
    );

    const rebuiltControlListing = execFileSync(
      "tar",
      ["-tzf", join(extractDir, "control.tar.gz")],
      { encoding: "utf8" },
    )
      .trim()
      .split("\n");
    assert.deepEqual(rebuiltControlListing, controlFiles);

    for (const [name, { content, mode }] of Object.entries(controlMetadata)) {
      const path = join(extractDir, name);
      assert.ok(existsSync(path), `missing control metadata ${name}`);
      assert.equal(readFileSync(path, "utf8"), content, name);
      assert.equal(statSync(path).mode & 0o777, mode, `${name} mode`);
    }
    assert.equal(statSync(join(extractDir, "md5sums")).mode & 0o777, 0o644);

    const extractedApps = join(extractDir, "usr/share/applications");
    assert.ok(existsSync(join(extractedApps, "music-player.desktop")));
    assert.ok(!existsSync(join(extractedApps, "Music Player.desktop")));
    const extractedDesktop = readFileSync(
      join(extractedApps, "music-player.desktop"),
      "utf8",
    );
    for (const line of [
      "Name=Music Player",
      "Exec=music-player",
      "Icon=music-player",
      "StartupWMClass=music-player",
    ]) {
      assert.ok(extractedDesktop.includes(`${line}\n`), `missing ${line}`);
    }
    assert.equal(
      readFileSync(join(extractDir, "usr/bin/music-player"), "utf8"),
      "test-binary\n",
    );
    for (const [, directory] of iconLayout) {
      assert.ok(
        existsSync(
          join(
            extractDir,
            "usr/share/icons/hicolor",
            directory,
            "apps/music-player.png",
          ),
        ),
        `missing packaged icon ${directory}`,
      );
    }

    const md5Lines = readFileSync(join(extractDir, "md5sums"), "utf8")
      .trim()
      .split("\n");
    const parsedSums = new Map(
      md5Lines.map((line) => {
        const match = line.match(/^([0-9a-f]{32})  (.+)$/);
        assert.ok(match, `malformed md5sums line: ${line}`);
        return [match[2], match[1]];
      }),
    );
    const expectedFiles = listFiles(extractDir).filter(
      (path) =>
        path !== "control" &&
        path !== "md5sums" &&
        path !== "debian-binary" &&
        path !== "control.tar.gz" &&
        path !== "data.tar.gz" &&
        !Object.hasOwn(controlMetadata, path),
    );
    assert.deepEqual([...parsedSums.keys()].sort(), expectedFiles);
    for (const [path, digest] of parsedSums) {
      assert.equal(digest, md5File(join(extractDir, path)), path);
    }
    assert.ok(parsedSums.has("usr/share/applications/music-player.desktop"));
    assert.ok(!parsedSums.has("usr/share/applications/Music Player.desktop"));
    assert.ok(parsedSums.has("usr/share/music-player/extra data.txt"));

    verifyWithDpkgDeb(
      outputDeb,
      temp,
      controlContent,
      controlMetadata,
      expectedFiles,
    );
  },
);

test(
  "Phase 17B: Debian control rebuild preserves ./ -prefixed control metadata and passes dpkg-deb checks",
  { skip: process.platform !== "linux" },
  (t) => {
    const temp = mkdtempSync(join(tmpdir(), "mp-deb-17b-"));
    t.after(() => rmSync(temp, { recursive: true, force: true }));

    const dataDir = join(temp, "data");
    const controlDir = join(temp, "control");
    const applicationsDir = join(dataDir, "usr/share/applications");
    mkdirSync(applicationsDir, { recursive: true });
    mkdirSync(join(dataDir, "usr/bin"), { recursive: true });
    mkdirSync(controlDir, { recursive: true });
    writeFileSync(join(applicationsDir, "Music Player.desktop"), desktopEntry);
    writeFileSync(join(dataDir, "usr/bin/music-player"), "test-binary\n");
    writeIcons(dataDir);

    const controlContent = [
      "Package: music-player",
      "Version: 0.1.1",
      "Architecture: amd64",
      "Installed-Size: 1",
      "Maintainer: Music Player Contributors",
      "Depends: libasound2, libwebkit2gtk-4.1-0, libgtk-3-0",
      "Description: Local lossless FLAC and WAV music player",
      "",
    ].join("\n");
    writeFileSync(join(controlDir, "control"), controlContent);

    const controlMetadata = {
      postinst: { content: "#!/bin/sh\nexit 0\n", mode: 0o755 },
      postrm: { content: "#!/bin/sh\n# postrm\n", mode: 0o755 },
      preinst: { content: "#!/bin/sh\n# preinst\n", mode: 0o755 },
      prerm: { content: "#!/bin/sh\n# prerm\n", mode: 0o755 },
      conffiles: { content: "/etc/music-player.conf\n", mode: 0o644 },
      triggers: {
        content: "interest-noawait /usr/share/icons/hicolor\n",
        mode: 0o644,
      },
      shlibs: {
        content: "libmusic-player 1 music-player (>= 0.1.1)\n",
        mode: 0o644,
      },
      symbols: {
        content: "libmusic-player.so.1 music-player #MINVER#\n",
        mode: 0o644,
      },
      "extra-metadata": {
        content: "custom control metadata preserved\n",
        mode: 0o640,
      },
    };
    writeMd5sums(dataDir, controlDir);
    chmodSync(join(controlDir, "md5sums"), 0o640);

    for (const [name, { content, mode }] of Object.entries(controlMetadata)) {
      const path = join(controlDir, name);
      writeFileSync(path, content);
      chmodSync(path, mode);
    }

    // dpkg-deb-style control archive: a ./ directory entry plus ./ -prefixed
    // members in a fixed order, with md5sums before the maintainer scripts.
    const originalMembers = [
      "./",
      "./control",
      "./md5sums",
      ...Object.keys(controlMetadata).map((name) => `./${name}`),
    ];

    writeFileSync(join(temp, "debian-binary"), "2.0\n");
    execFileSync(
      "tar",
      [
        "-czf",
        "data.tar.gz",
        "--owner=0",
        "--group=0",
        "--numeric-owner",
        "-C",
        dataDir,
        "usr",
      ],
      { cwd: temp },
    );
    execFileSync(
      "tar",
      [
        "-czf",
        "control.tar.gz",
        "--owner=0",
        "--group=0",
        "--numeric-owner",
        "--no-recursion",
        "-C",
        controlDir,
        ...originalMembers,
      ],
      { cwd: temp },
    );
    const fixtureDeb = join(temp, "fixture.deb");
    execFileSync("ar", [
      "rc",
      fixtureDeb,
      "debian-binary",
      "control.tar.gz",
      "data.tar.gz",
    ], { cwd: temp });

    const outputDeb = join(temp, "normalized.deb");
    execFileSync(join(root, "scripts/prepare-deb.sh"), [fixtureDeb, outputDeb]);

    assert.deepEqual(
      execFileSync("ar", ["t", outputDeb], { encoding: "utf8" }).trim().split("\n"),
      ["debian-binary", "control.tar.gz", "data.tar.gz"],
    );

    const extractDir = join(temp, "extracted");
    mkdirSync(extractDir);
    execFileSync("ar", ["x", outputDeb], { cwd: extractDir });
    const rebuiltMembers = execFileSync(
      "tar",
      ["-tzf", join(extractDir, "control.tar.gz")],
      { encoding: "utf8" },
    )
      .trim()
      .split("\n");
    assert.deepEqual(rebuiltMembers, originalMembers);

    execFileSync("tar", ["-xzf", "control.tar.gz"], { cwd: extractDir });
    execFileSync("tar", ["-xzf", "data.tar.gz"], { cwd: extractDir });
    assert.equal(
      readFileSync(join(extractDir, "control"), "utf8"),
      controlContent,
    );

    for (const [name, { content, mode }] of Object.entries(controlMetadata)) {
      const path = join(extractDir, name);
      assert.equal(readFileSync(path, "utf8"), content, name);
      assert.equal(statSync(path).mode & 0o777, mode, `${name} mode`);
    }
    assert.equal(
      statSync(join(extractDir, "md5sums")).mode & 0o777,
      0o640,
      "md5sums mode",
    );

    const expectedFiles = listFiles(extractDir).filter(
      (path) =>
        path !== "control" &&
        path !== "md5sums" &&
        path !== "debian-binary" &&
        path !== "control.tar.gz" &&
        path !== "data.tar.gz" &&
        !Object.hasOwn(controlMetadata, path),
    );
    const md5Lines = readFileSync(join(extractDir, "md5sums"), "utf8")
      .trim()
      .split("\n");
    const parsedSums = new Map(
      md5Lines.map((line) => {
        const match = line.match(/^([0-9a-f]{32})  (.+)$/);
        assert.ok(match, `malformed md5sums line: ${line}`);
        return [match[2], match[1]];
      }),
    );
    assert.deepEqual([...parsedSums.keys()].sort(), expectedFiles.sort());
    for (const [path, digest] of parsedSums) {
      assert.equal(digest, md5File(join(extractDir, path)), path);
    }
    assert.ok(parsedSums.has("usr/share/applications/music-player.desktop"));
    assert.ok(!parsedSums.has("usr/share/applications/Music Player.desktop"));

    verifyWithDpkgDeb(
      outputDeb,
      temp,
      controlContent,
      controlMetadata,
      expectedFiles,
    );
  },
);

test("AppImage preparation preserves the host Wayland exclusion and workflow normalizes both packages", () => {
  const appimageScript = read("scripts/prepare-appimage.sh");
  for (const library of [
    "libwayland-client",
    "libwayland-cursor",
    "libwayland-egl",
    "libwayland-server",
  ]) {
    assert.ok(
      appimageScript.includes(library),
      `AppImage script must keep excluding ${library}`,
    );
  }
  assert.match(appimageScript, /normalize-appimage-appdir\.sh/);

  const workflow = read(".github/workflows/release.yml");
  assert.match(workflow, /scripts\/prepare-deb\.sh/);
  assert.match(workflow, /scripts\/prepare-appimage\.sh/);
  assert.match(workflow, /music-player\.desktop/);
});

test("README documents portal runtime requirements and Linux desktop integration", () => {
  const readme = read("README.md");
  for (const phrase of [
    "XDG Desktop Portal",
    "org.freedesktop.portal.FileChooser",
    "zenity",
    "music-player.desktop",
    "Name=Music Player",
    "Exec=music-player",
    "Icon=music-player",
  ]) {
    assert.ok(
      readme.includes(phrase),
      `README missing Linux integration documentation: ${phrase}`,
    );
  }
});
