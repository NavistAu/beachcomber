import {useEffect, useMemo, useState} from 'react';
import Layout from '@theme/Layout';
import Link from '@docusaurus/Link';
import styles from './cove.module.css';

const INDEX_URL =
  'https://raw.githubusercontent.com/NavistAu/beachcomber-cove/main/index.json';
const OFFICIAL_AUTHOR = 'https://github.com/NavistAu';

interface CoveEntry {
  path?: string;
  name: string;
  version: string;
  description?: string;
  author?: string;
  source?: string;
  assets?: string[];
  deprecated?: string;
  archived?: boolean;
  moved_to?: string;
}

interface CoveIndex {
  ditty?: CoveEntry[];
  renames?: Record<string, string>;
}

const FALLBACK_ENTRIES: CoveEntry[] = [
  {
    path: 'comb/ui',
    name: 'ui',
    version: '0.15.0',
    description:
      'Official live TUI (combtop) for watching providers, Sources, cache tiers, and timing in real time.',
    author: 'https://github.com/NavistAu',
    source: 'https://github.com/NavistAu/beachcomber',
    assets: ['config', 'bin'],
  },
  {
    path: 'comb/showcase',
    name: 'showcase',
    version: '0.15.0',
    description:
      'Interactive showcase ditty with pure-MiniJinja sample Sources and templates to explore beachcomber features.',
    author: 'https://github.com/NavistAu',
    source: 'https://github.com/NavistAu/beachcomber',
    assets: ['config'],
  },
];

const ASSET_TYPES = ['config', 'theme', 'plugin', 'bin'] as const;

function displayAuthor(author: string): string {
  return author.startsWith('https://') ? author.slice('https://'.length) : author;
}

function entryPath(entry: CoveEntry): string {
  return entry.path && entry.path.length > 0 ? entry.path : entry.name;
}

function entryNamespace(entry: CoveEntry): string | null {
  const full = entryPath(entry);
  const slash = full.indexOf('/');
  return slash > 0 ? full.slice(0, slash) : null;
}

function safeHttpsUrl(url: string | undefined): string | null {
  if (!url) return null;
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'https:' ? parsed.toString() : null;
  } catch {
    return null;
  }
}

export default function CoveExplorer(): JSX.Element {
  const [entries, setEntries] = useState<CoveEntry[]>([]);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [usingFallback, setUsingFallback] = useState(false);
  const [reloadTick, setReloadTick] = useState(0);

  const [query, setQuery] = useState('');
  const [namespace, setNamespace] = useState<string>('All');
  const [assetFilters, setAssetFilters] = useState<string[]>([]);
  const [showArchived, setShowArchived] = useState(false);
  const [copiedPath, setCopiedPath] = useState<string | null>(null);

  useEffect(() => {
    const controller = new AbortController();
    setLoading(true);
    setLoadError(null);
    setUsingFallback(false);

    fetch(INDEX_URL, {signal: controller.signal})
      .then(async (res) => {
        if (!res.ok) {
          throw new Error(`HTTP ${res.status}`);
        }
        const data = (await res.json()) as CoveIndex;
        const list = Array.isArray(data.ditty) ? data.ditty : [];
        setEntries(list);
      })
      .catch((err: unknown) => {
        if (controller.signal.aborted) return;
        const message = err instanceof Error ? err.message : String(err);
        setLoadError(message);
        setEntries(FALLBACK_ENTRIES);
        setUsingFallback(true);
      })
      .finally(() => {
        if (!controller.signal.aborted) {
          setLoading(false);
        }
      });

    return () => controller.abort();
  }, [reloadTick]);

  const namespaces = useMemo(() => {
    const found = new Set<string>(['comb']);
    for (const entry of entries) {
      const ns = entryNamespace(entry);
      if (ns) found.add(ns);
    }
    return ['All', ...Array.from(found).sort()];
  }, [entries]);

  const filtered = useMemo(() => {
    const needle = query.trim().toLowerCase();
    return entries
      .filter((entry) => {
        if (!showArchived && (entry.archived || entry.moved_to)) {
          return false;
        }
        if (namespace !== 'All' && entryNamespace(entry) !== namespace) {
          return false;
        }
        if (assetFilters.length > 0) {
          const have = entry.assets ?? [];
          if (!assetFilters.every((asset) => have.includes(asset))) {
            return false;
          }
        }
        if (needle.length > 0) {
          const hay = [
            entryPath(entry),
            entry.name,
            entry.description ?? '',
            entry.author ?? '',
          ]
            .join('\n')
            .toLowerCase();
          if (!hay.includes(needle)) {
            return false;
          }
        }
        return true;
      })
      .sort((a, b) => entryPath(a).localeCompare(entryPath(b)));
  }, [entries, showArchived, namespace, assetFilters, query]);

  const toggleAsset = (asset: string) => {
    setAssetFilters((prev) =>
      prev.includes(asset) ? prev.filter((a) => a !== asset) : [...prev, asset],
    );
  };

  const copyCommand = async (targetPath: string) => {
    const cmd = `comb ditty add ${targetPath}`;
    try {
      await navigator.clipboard.writeText(cmd);
      setCopiedPath(targetPath);
      window.setTimeout(() => {
        setCopiedPath((cur) => (cur === targetPath ? null : cur));
      }, 1800);
    } catch {
      setCopiedPath(null);
    }
  };

  return (
    <Layout
      title="Cove Explorer"
      description="Search and browse official and community ditties for beachcomber."
    >
      <main className={styles.page}>
        <header className={styles.hero}>
          <div className={styles.heroEyebrow}>NavistAu / beachcomber-cove</div>
          <h1 className={styles.title}>Cove Explorer</h1>
          <p className={styles.subtitle}>
            Discover provider configs, native plugins, and sister commands installable with{' '}
            <code>comb ditty add</code>.{' '}
            <Link to="/docs/ditties/overview">Read the ditties guide &rarr;</Link>
          </p>
        </header>

        <section className={styles.controls} aria-label="Filter ditties">
          <div className={styles.searchRow}>
            <input
              type="search"
              className={styles.searchInput}
              placeholder="Search by path, name, description, or author..."
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              aria-label="Search ditties"
            />
            <label className={styles.archivedToggle}>
              <input
                type="checkbox"
                checked={showArchived}
                onChange={(e) => setShowArchived(e.target.checked)}
              />
              Show archived
            </label>
          </div>

          <div className={styles.filterRow}>
            <div className={styles.pillGroup} role="group" aria-label="Namespace filter">
              {namespaces.map((ns) => (
                <button
                  key={ns}
                  type="button"
                  className={`${styles.pill} ${namespace === ns ? styles.pillActive : ''}`}
                  onClick={() => setNamespace(ns)}
                >
                  {ns}
                </button>
              ))}
            </div>

            <div className={styles.pillGroup} role="group" aria-label="Asset type filter">
              {ASSET_TYPES.map((asset) => {
                const active = assetFilters.includes(asset);
                return (
                  <button
                    key={asset}
                    type="button"
                    className={`${styles.assetToggle} ${active ? styles.assetToggleActive : ''}`}
                    onClick={() => toggleAsset(asset)}
                    aria-pressed={active}
                  >
                    {asset}
                  </button>
                );
              })}
            </div>
          </div>
        </section>

        {usingFallback && (
          <div className={styles.notice} role="status">
            <span>
              Could not load live <code>index.json</code> ({loadError}). Showing built-in preview
              entries for <code>comb/ui</code> and <code>comb/showcase</code>.
            </span>
            <button
              type="button"
              className={styles.retryButton}
              onClick={() => setReloadTick((t) => t + 1)}
            >
              Retry
            </button>
          </div>
        )}

        {loading ? (
          <div className={styles.stateBox} role="status">
            Loading community index from <code>beachcomber-cove</code>...
          </div>
        ) : filtered.length === 0 ? (
          <div className={styles.stateBox}>
            <p className={styles.stateTitle}>No matching ditties found.</p>
            <p className={styles.stateText}>
              Try clearing your filters
              {!showArchived ? ' or enabling "Show archived"' : ''}.
            </p>
          </div>
        ) : (
          <section className={styles.grid} aria-label="Ditty catalog">
            {filtered.map((entry) => {
              const path = entryPath(entry);
              const installTarget = entry.moved_to ?? path;
              const command = `comb ditty add ${installTarget}`;
              const isOfficial = entry.author === OFFICIAL_AUTHOR;
              const authorUrl =
                entry.author && entry.author.startsWith('https://')
                  ? safeHttpsUrl(entry.author)
                  : null;
              const sourceUrl = safeHttpsUrl(entry.source);
              const copied = copiedPath === installTarget;

              return (
                <article
                  key={path}
                  className={`${styles.card} ${entry.archived ? styles.cardArchived : ''}`}
                >
                  <div className={styles.cardHeader}>
                    <div className={styles.cardTitleGroup}>
                      <h2 className={styles.cardPath}>{path}</h2>
                      <span className={styles.cardVersion}>v{entry.version}</span>
                    </div>
                    {isOfficial && <span className={styles.officialBadge}>NavistAu</span>}
                  </div>

                  {entry.moved_to && (
                    <div className={`${styles.callout} ${styles.calloutMoved}`}>
                      Moved to <code>{entry.moved_to}</code>
                    </div>
                  )}
                  {entry.deprecated && (
                    <div className={`${styles.callout} ${styles.calloutDeprecated}`}>
                      Deprecated: {entry.deprecated}
                    </div>
                  )}
                  {entry.archived && (
                    <div className={`${styles.callout} ${styles.calloutArchived}`}>
                      Archived — no longer maintained
                    </div>
                  )}

                  <p className={styles.cardDesc}>
                    {entry.description || 'No description provided.'}
                  </p>

                  <div className={styles.metaRow}>
                    <div className={styles.badges}>
                      {(entry.assets ?? []).map((asset) => (
                        <span key={asset} className={styles.assetBadge}>
                          {asset}
                        </span>
                      ))}
                    </div>
                    <div className={styles.authorMeta}>
                      {entry.author && (
                        <span>
                          by{' '}
                          {authorUrl ? (
                            <a
                              href={authorUrl}
                              target="_blank"
                              rel="noopener noreferrer"
                              className={styles.sourceLink}
                            >
                              {displayAuthor(entry.author)}
                            </a>
                          ) : (
                            entry.author
                          )}
                        </span>
                      )}
                      {sourceUrl && (
                        <a
                          href={sourceUrl}
                          target="_blank"
                          rel="noopener noreferrer"
                          className={styles.sourceLink}
                        >
                          Source &nearr;
                        </a>
                      )}
                    </div>
                  </div>

                  <div className={styles.installBar}>
                    <code className={styles.installCmd}>{command}</code>
                    <button
                      type="button"
                      className={styles.copyButton}
                      onClick={() => copyCommand(installTarget)}
                      aria-label={`Copy command ${command}`}
                    >
                      {copied ? 'Copied' : 'Copy'}
                    </button>
                  </div>
                </article>
              );
            })}
          </section>
        )}

        <footer className={styles.footerNote}>
          Want to publish a ditty? Follow the{' '}
          <Link to="/docs/ditties/authoring">authoring guide</Link> and open a PR against{' '}
          <a
            href="https://github.com/NavistAu/beachcomber-cove"
            target="_blank"
            rel="noopener noreferrer"
          >
            NavistAu/beachcomber-cove
          </a>
          .
        </footer>
      </main>
    </Layout>
  );
}
