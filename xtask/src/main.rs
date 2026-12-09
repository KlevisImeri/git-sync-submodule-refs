fn main() -> anyhow::Result<()> {
    klevis_xtask::Config::new()
        .musl(true)
        .rpm_requires(["git"])
        .require_tool("make", ["--version"])
        .require_tool("aeneas", ["-version"])
        .require_tool("charon", ["version"])
        .require_tool("lake", ["--version"])
        .pre_check("make", ["verify-lean"])
        .run()
}
