//! The recipes in `examples/recipes/`, each run from its `test.toml` against
//! an isolated daemon with recorded HTTP (`test-hooks`). A second integration
//! binary, kept out of the default run: `cargo xtask recipes`.

/// The suite's isolation helpers, shared by `#[path]`.
#[allow(dead_code)]
#[path = "../suite/common"]
mod common {
    pub mod daemon;
    pub mod poll;
    pub mod socket;
}

mod harness;

/// One module per recipe, named for its directory (`-` as `_`).
macro_rules! recipes {
    ($($slug:ident),* $(,)?) => {
        $(mod $slug {
            #[test]
            fn recipe() {
                crate::harness::run(stringify!($slug));
            }
        })*
        const SLUGS: &[&str] = &[$(stringify!($slug)),*];
    };
}

recipes!(
    quote_of_the_day,
    weather,
    one_piece,
    iss_pass,
    hacker_news,
    home_assistant,
    thermostat_wars,
    business_pulse,
    wordle,
    now_playing,
    dev_server,
    coffee_shop,
    pomodoro,
    tech_debt,
    shell_history,
    worst_battery_day,
    node_modules_mass,
    rust_target_whales,
    norway_problem,
    banana_scale,
    claude_odometer,
    presentation_mode,
    vibe_check,
    werewolf_mode,
    mercury_retrograde,
    dont_deploy_on_friday,
    deploy_freeze,
    magic_8_ball,
    deploy_confidence,
    claude_code,
);

/// Every recipe directory has a module here, and every module a directory.
#[test]
fn every_recipe_is_tested() {
    let mut found: Vec<String> = std::fs::read_dir(harness::recipes_dir())
        .map(|dirs| {
            dirs.flatten()
                .filter(|d| d.path().join("test.toml").is_file())
                .map(|d| d.file_name().to_string_lossy().replace('-', "_"))
                .collect()
        })
        .unwrap_or_default();
    found.sort();
    let mut listed: Vec<String> = SLUGS.iter().map(|s| s.to_string()).collect();
    listed.sort();
    assert_eq!(
        found, listed,
        "examples/recipes/ and the recipes! list differ"
    );
}
