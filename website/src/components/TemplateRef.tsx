import React, { type ReactNode } from 'react';
import styles from './TemplateRef.module.css';

type Avail = boolean | string | undefined;

export interface ItemProps {
  sig: string;
  client?: Avail;
  source?: Avail;
  provider?: Avail;
  children: ReactNode;
}

function renderAvail(val: Avail): ReactNode {
  if (val === true) {
    return (
      <span className={styles.yes} title="Available" aria-label="Yes">
        ✓
      </span>
    );
  }
  if (!val) {
    return (
      <span className={styles.no} title="Not available" aria-label="No">
        —
      </span>
    );
  }
  return <span className={styles.note}>{val}</span>;
}

export function Item({ sig, client, source, provider, children }: ItemProps): ReactNode {
  return (
    <tbody className={styles.itemGroup}>
      <tr className={styles.sigRow}>
        <td className={styles.sigCell}>
          <code>{sig}</code>
        </td>
        <td className={styles.availCell}>{renderAvail(client)}</td>
        <td className={styles.availCell}>{renderAvail(source)}</td>
        <td className={styles.availCell}>{renderAvail(provider)}</td>
      </tr>
      <tr className={styles.descRow}>
        <td colSpan={4} className={styles.descCell}>
          {children}
        </td>
      </tr>
    </tbody>
  );
}

export function ItemTable({ children }: { children: ReactNode }): ReactNode {
  return (
    <div className={styles.tableWrap}>
      <table className={styles.refTable}>
        <thead>
          <tr>
            <th className={styles.sigHeader}>Item</th>
            <th className={styles.availHeader}>Client</th>
            <th className={styles.availHeader}>Source</th>
            <th className={styles.availHeader}>Provider</th>
          </tr>
        </thead>
        {children}
      </table>
    </div>
  );
}

export function SubRow({
  name,
  def,
  children,
}: {
  name: string;
  def: string;
  children: ReactNode;
}): ReactNode {
  return (
    <tr>
      <td className={styles.subKey}>
        <code>{name}</code>
      </td>
      <td className={styles.subDesc}>{children}</td>
      <td className={styles.subDef}>
        <code>{def}</code>
      </td>
    </tr>
  );
}

export function SubTable({
  headers = ['Key', 'Meaning', 'Default'],
  children,
}: {
  headers?: [string, string, string];
  children: ReactNode;
}): ReactNode {
  return (
    <div className={styles.subTableWrap}>
      <table className={styles.subTable}>
        <thead>
          <tr>
            <th className={styles.subKeyHeader}>{headers[0]}</th>
            <th className={styles.subDescHeader}>{headers[1]}</th>
            <th className={styles.subDefHeader}>{headers[2]}</th>
          </tr>
        </thead>
        <tbody>{children}</tbody>
      </table>
    </div>
  );
}
