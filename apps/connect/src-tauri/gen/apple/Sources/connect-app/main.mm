// The Rust side has everything else. `start_app` comes from the macro of Tauri in
// `src/lib.rs`.
extern "C" void start_app(void);

int main(void) {
  start_app();
  return 0;
}
