// The app is built as a client-rendered SPA by adapter-static. All loads run
// in the browser against the same-origin Rust API. Keep SSR off so no server
// load or server-only module is required at runtime.
export const ssr = false;
