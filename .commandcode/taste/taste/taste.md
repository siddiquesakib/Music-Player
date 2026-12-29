# Taste
- Ends each implementation step expecting the full verification suite to actually be run and reported honestly: `cargo fmt --check`, `cargo check --all-targets`, `cargo test` (from `src-tauri`) and `npm run build` (from project root), with no claim of passing tests unless they ran. Confidence: 0.7
- Wants changes implemented directly in the existing project files, not delivered as suggested CSS or example code snippets. Confidence: 0.65
- Prefers extending the existing architecture in place — no new frameworks, no unnecessary Rust/npm dependencies, no gratuitous component rewrites — over replacing working code. Confidence: 0.65
- Wants schema changes applied as additive, versioned migrations on the one existing SQLite database (PRAGMA user_version, foreign keys/cascades) that preserve existing tables, track IDs, metadata and artwork references — never dropping or recreating the database. Confidence: 0.65
- When logic is hard to test directly (e.g. React hooks), prefers extracting the smallest pure, dependency-free module and testing it with Node's built-in test runner, stating the limitation explicitly rather than adding testing-library/jsdom or other test dependencies. Confidence: 0.6
- App must stay fully offline: no online services, streaming integrations or external APIs. Confidence: 0.6
- Wants the existing visual design language preserved when adding features — matching the current dark theme, typography, spacing and color scheme, with compact controls and no full redesign or new CSS/UI framework. Confidence: 0.6
