//! `cast-server` binary: run the local overlay host with the built-in demo
//! control room. Prints `CAST_SERVER_LISTENING <url> PIN=<pin>` on startup.

use std::path::PathBuf;
use std::sync::Arc;

use cast_server::{start_server, OverlayHub, ServerConfig};

fn main_text() -> &'static str {
    "cast-server — Habiff Cast local overlay host\n\nUSAGE:\n  cast-server [--port <1-65535>] [--pin <6 digits>] [--overlay-dir <path>]\n\nROUTES:\n  GET /overlay/scorebug | /overlay/ticker | /overlay/intermission | /overlay/lower-third\n  GET /ws/overlay      WebSocket snapshot stream (OBS Browser Sources)\n  GET /touch           Touch director (PIN protected)\n  GET /health          Health and match summary\n"
}

#[tokio::main]
async fn main() {
    let mut port: u16 = 4880;
    let mut pin: Option<String> = None;
    let mut overlay_dir: Option<PathBuf> = None;

    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--port" => {
                if let Some(value) = args.get(index + 1) {
                    if let Ok(parsed) = value.parse::<u16>() {
                        port = parsed;
                    }
                    index += 1;
                }
            }
            "--pin" => {
                if let Some(value) = args.get(index + 1) {
                    pin = Some(value.clone());
                    index += 1;
                }
            }
            "--overlay-dir" => {
                if let Some(value) = args.get(index + 1) {
                    overlay_dir = Some(PathBuf::from(value));
                    index += 1;
                }
            }
            "--help" | "-h" => {
                print!("{}", main_text());
                return;
            }
            other => {
                eprintln!("warning: unknown argument `{other}` (use --help)");
            }
        }
        index += 1;
    }

    let hub = Arc::new(OverlayHub::default_demo());
    let config = ServerConfig {
        bind_addr: format!("127.0.0.1:{port}"),
        touch_pin: pin,
        overlay_dir,
    };

    match start_server(config, hub).await {
        Ok(handle) => {
            println!(
                "CAST_SERVER_LISTENING http://{} PIN={}",
                handle.local_addr(),
                handle.pin()
            );
            let _ = tokio::signal::ctrl_c().await;
            handle.shutdown().await;
            println!("CAST_SERVER_STOPPED");
        }
        Err(error) => {
            eprintln!("cast-server failed to start: {error}");
            std::process::exit(1);
        }
    }
}
