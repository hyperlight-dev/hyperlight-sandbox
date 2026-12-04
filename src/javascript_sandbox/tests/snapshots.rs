use hyperlight_sandbox::SandboxBuilder;
use hyperlight_sandbox_javascript::HyperlightJs;

#[test]
fn repeated_snapshots_preserve_state_and_earlier_handles() {
    let mut sandbox = SandboxBuilder::new().guest(HyperlightJs).build().unwrap();
    let result = sandbox.run("globalThis.chunks = [];").unwrap();
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    let initial = sandbox.snapshot().unwrap();

    for iteration in 1..=40 {
        let result = sandbox
            .run("globalThis.chunks.push(new Array(4096).fill(globalThis.chunks.length));")
            .unwrap();
        assert_eq!(result.exit_code, 0, "{}", result.stderr);
        let snapshot = sandbox
            .snapshot()
            .unwrap_or_else(|error| panic!("snapshot {iteration} failed: {error:#}"));
        sandbox.restore(&snapshot).unwrap();
        let result = sandbox
            .run("console.log(globalThis.chunks.length);")
            .unwrap();
        assert_eq!(result.exit_code, 0, "{}", result.stderr);
        assert_eq!(result.stdout.trim(), iteration.to_string());
    }

    sandbox.restore(&initial).unwrap();
    let result = sandbox
        .run("console.log(globalThis.chunks.length);")
        .unwrap();
    assert_eq!(result.exit_code, 0, "{}", result.stderr);
    assert_eq!(result.stdout.trim(), "0");
}
