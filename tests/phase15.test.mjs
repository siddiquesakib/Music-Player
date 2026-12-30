import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";

const root = process.cwd();
const read = (path) => readFileSync(join(root, path), "utf8");
const readBytes = (path) => readFileSync(join(root, path));

function parsePngHeader(buffer) {
  const signature = buffer.subarray(0, 8).toString("hex");
  assert.equal(signature, "89504e470d0a1a0a", "Expected valid PNG signature");
  const width = buffer.readUInt32BE(16);
  const height = buffer.readUInt32BE(20);
  const colorType = buffer.readUInt8(25);
  return { width, height, colorType };
}

test("original source logo asset remains untouched", () => {
  const logoPath = "assets/branding/app-logo.png";
  assert.ok(existsSync(join(root, logoPath)));
  const digest = createHash("sha256").update(readBytes(logoPath)).digest("hex");
  assert.equal(
    digest,
    "b15cc56b1d895f2dbb45eb85993b64dbf4031ecd2d793453b162b3d84f0df031",
  );
});

test("derived icon assets are valid square RGBA PNGs at expected sizes", () => {
  const expected = [
    ["src-tauri/icons/16x16.png", 16],
    ["src-tauri/icons/24x24.png", 24],
    ["src-tauri/icons/32x32.png", 32],
    ["src-tauri/icons/48x48.png", 48],
    ["src-tauri/icons/64x64.png", 64],
    ["src-tauri/icons/128x128.png", 128],
    ["src-tauri/icons/128x128@2x.png", 256],
    ["src-tauri/icons/256x256.png", 256],
    ["src-tauri/icons/icon.png", 512],
    ["src/assets/app-icon.png", 256],
    ["public/app-icon.png", 64],
  ];
  for (const [path, size] of expected) {
    assert.ok(existsSync(join(root, path)), `Missing icon: ${path}`);
    const header = parsePngHeader(readBytes(path));
    assert.equal(header.width, size, `${path} width`);
    assert.equal(header.height, size, `${path} height`);
    assert.equal(header.colorType, 6, `${path} should be RGBA`);
  }
  assert.ok(existsSync(join(root, "src-tauri/icons/icon.ico")));
  assert.ok(existsSync(join(root, "src-tauri/icons/icon.icns")));
  assert.ok(!existsSync(join(root, "src-tauri/icons/ios")));
  assert.ok(!existsSync(join(root, "src-tauri/icons/android")));
});

test("application identity, metadata, and favicon are consistent", () => {
  const pkg = JSON.parse(read("package.json"));
  const cargo = read("src-tauri/Cargo.toml");
  const config = JSON.parse(read("src-tauri/tauri.conf.json"));
  const html = read("index.html");
  const readme = read("README.md");

  assert.equal(pkg.name, "my-music-player");
  assert.equal(pkg.version, "0.1.0");
  assert.match(cargo, /^name = "my-music-player"$/m);
  assert.match(cargo, /^version = "0\.1\.0"$/m);
  assert.equal(config.productName, "My Music Player");
  assert.equal(config.version, "0.1.0");
  assert.equal(config.identifier, "com.ts.my-music-player");
  assert.equal(config.app.windows[0].title, "My Music Player");
  assert.match(config.bundle.targets.join(","), /deb/);
  assert.match(config.bundle.targets.join(","), /appimage/);
  for (const icon of [
    "icons/16x16.png",
    "icons/24x24.png",
    "icons/32x32.png",
    "icons/48x48.png",
    "icons/64x64.png",
    "icons/128x128.png",
    "icons/128x128@2x.png",
    "icons/256x256.png",
    "icons/icon.png",
    "icons/icon.icns",
    "icons/icon.ico",
  ]) {
    assert.ok(config.bundle.icon.includes(icon), `tauri.conf.json missing ${icon}`);
  }
  assert.match(html, /href="\/app-icon\.png"/);
  assert.doesNotMatch(html, /vite\.svg/);
  assert.match(html, /<title>My Music Player<\/title>/);
  assert.match(readme, /^# My Music Player$/m);
});

test("UI integrates app logo in Sidebar and About tab without altering core architecture", () => {
  const sidebar = read("src/components/Sidebar.jsx");
  const settings = read("src/components/SettingsPanel.jsx");
  const css = read("src/App.css");

  assert.match(sidebar, /import appIcon from "\.\.\/assets\/app-icon\.png"/);
  assert.match(sidebar, /className="sidebar-brand-icon"/);
  assert.match(settings, /import appIcon from "\.\.\/assets\/app-icon\.png"/);
  assert.match(settings, /\{ key: "about", label: "About" \}/);
  assert.match(settings, /getName/);
  assert.match(settings, /getVersion/);
  assert.match(settings, /com\.ts\.my-music-player/);
  assert.match(css, /\.sidebar-brand-icon/);
  assert.match(css, /\.settings-about-icon/);
  assert.match(css, /\.settings-about-meta/);
});
