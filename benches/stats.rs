//! What timing a Source run costs, end to end: `Runs` driving a trivial Source
//! with a persist manager attached and its stats writer started, `history` on
//! against off. The `providers` bench calls `Source::execute` directly and the
//! `socket` bench has no persist manager, so neither sees this path.

use beachcomber::cache::Cache;
use beachcomber::config::Config;
use beachcomber::persist::{PersistManager, PutStore};
use beachcomber::provider::registry::ProviderRegistry;
use beachcomber::provider::source_call::instance_key;
use beachcomber::provider::{FieldSchema, Schedule, Source, SourceMetadata, SourceResult, Value};
use beachcomber::run::Want;
use beachcomber::stats::StatsSettings;
use criterion::{Criterion, criterion_group, criterion_main};
use std::sync::Arc;

struct Trivial(SourceMetadata);

impl Source for Trivial {
    fn metadata(&self) -> &SourceMetadata {
        &self.0
    }

    fn execute(&self, _: Option<&str>) -> Result<SourceResult, String> {
        let mut result = SourceResult::new();
        result.insert("n", Value::Int(1));
        Ok(result)
    }
}

fn bench_run(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let dir = tempfile::TempDir::new().unwrap();
    let mut stores = Config::default().resolved_persist_stores().unwrap();
    stores.retain(|name, _| name == "stats");
    stores.get_mut("stats").unwrap().path = dir.path().join("stats.db");
    let mgr = Arc::new(PersistManager::open(&stores, "stats", None));
    mgr.start_stats_writer();

    let mut group = c.benchmark_group("run");
    for (name, history) in [("history_on", true), ("history_off", false)] {
        let meta = SourceMetadata {
            name: "s".into(),
            fields: vec![FieldSchema { name: "n".into() }],
            schedule: Schedule::default(),
            stats: Arc::new(StatsSettings {
                history,
                ..Default::default()
            }),
        };
        let mut registry = ProviderRegistry::new();
        registry
            .register_sources("p", vec![Box::new(Trivial(meta))])
            .unwrap();
        let registry = Arc::new(registry);
        let cache = Arc::new(Cache::new());
        cache.set_put_store(PutStore::from_arc(Arc::clone(&mgr)).0);
        let key = instance_key("p", "s", None);
        group.bench_function(name, |b| {
            b.to_async(&rt).iter(|| async {
                registry
                    .runs()
                    .start(Want::Forced, &registry, &cache, &key)
                    .expect("a run starts")
                    .outcome()
                    .await
            })
        });
    }
    group.finish();
    mgr.stop_stats_writer();
}

criterion_group!(benches, bench_run);
criterion_main!(benches);
