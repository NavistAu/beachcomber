import React, { type ReactNode } from 'react';
import Link from '@docusaurus/Link';
import glossary from '@site/src/data/glossary.json';
import styles from './GlossaryTerm.module.css';

interface GlossaryEntry {
  id: string;
  term: string;
  summary: string;
}

const BY_ID: Record<string, GlossaryEntry> = Object.fromEntries(
  (glossary as GlossaryEntry[]).map((entry) => [entry.id, entry]),
);

export default function GlossaryTerm({
  id,
  children,
}: {
  id: string;
  children: ReactNode;
}): ReactNode {
  const entry = BY_ID[id];
  if (!entry) {
    return <>{children}</>;
  }

  return (
    <span className={styles.wrap}>
      <Link
        to={`/docs/reference/glossary#${entry.id}`}
        className={styles.term}
        aria-label={`${entry.term}: ${entry.summary}`}
      >
        {children}
      </Link>
      <span className={styles.tooltip} role="tooltip">
        <strong className={styles.tooltipTitle}>{entry.term}</strong>
        <span className={styles.tooltipBody}>{entry.summary}</span>
      </span>
    </span>
  );
}
