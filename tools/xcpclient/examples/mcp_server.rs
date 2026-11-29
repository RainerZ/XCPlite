// mcp_server
// An own MCP server with the xcpclient library
//
// A server to observe a target: the tools which change the target (xcp_write, xcp_load_parameters) do not exist.
// It talks MCP on stdin and stdout, so it is started by an MCP host (an AI assistant) and not by hand, for example
//
//   claude mcp add xcp-readonly -- <path>/target/debug/examples/mcp_server [<ip>[:<port>]]
//
// The address is the default of the tool xcp_connect, 127.0.0.1:5555 if not given, the protocol is UDP.
// The tools and other hosts are described in docs/MCP.md of the XCPlite repository.
//
// cargo build --example mcp_server

use xcpclient::mcp::McpOptions;

#[tokio::main]
async fn main() {
    let options = McpOptions {
        dest_addr: std::env::args().nth(1).unwrap_or("127.0.0.1".to_string()),
        read_only: true,
        ..Default::default()
    };

    // stdout belongs to the MCP messages, the log goes to stderr
    let log_level = log::LevelFilter::Info;
    let logger = env_logger::Builder::new().filter_level(log_level).target(env_logger::Target::Stderr).build();

    let result = xcpclient::mcp::run(options, logger, log_level).await;
    if let Err(e) = &result {
        eprintln!("Error: {e}");
    }
    // Exit here, the runtime would wait for the blocking read of stdin
    std::process::exit(if result.is_ok() { 0 } else { 1 });
}
