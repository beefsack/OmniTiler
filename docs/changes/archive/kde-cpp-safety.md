# KDE C++ ownership and sanitizer checks (D2.1)

Implements the pre-0.1 C++ safety requirements from the [R21 decision](../../decisions/engine.md#kde-effect-rust-migration-sequence-r21) without changing effect or Settings behavior.

The effect owns the presentation D-Bus object, gesture facts source, and input filter with `std::unique_ptr`; it still destroys each at its required teardown point. Scene items remain values. KWin window and output references are observers; guarded observations use `QPointer` and the window sets are signal-pruned. The presentation stage unbinds its facts observer before the endpoint is destroyed.

The settings module owns the live shortcut stores, but borrows injected stores. It stops its Qt-parented thread before releasing the live stores. The worker is deleted on its own thread through Qt's `finished`/`deleteLater` lifecycle; its `QPointer` does not own it.

`nix build .#checks.x86_64-linux.native-effect-tests` runs the full native CTest suite with ASan and UBSan. The effect and KCM plugins are built without instrumentation so ordinary KWin and Qt hosts can load them. The CMake default remains `OFF`.

The first sanitizer run exposed leaked `KCModule::widget()` trees in existing standalone KCM fixtures: they created modules with no parent, unlike the production loader which supplies a QWidget. The fixtures now give each module a scoped QWidget owner. LeakSanitizer remains enabled; no tests or assertions were removed.

Both the sanitizer flake check and the same `mkNativeEffect` derivation with tests enabled and sanitizers at the default built the effect and both KCMs and passed all 38 CTest cases. The 13 project test executables linked both sanitizer runtimes in the instrumented build; none of the three plugins did. No live KWin test was run.
