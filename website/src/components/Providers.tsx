import Link from '@docusaurus/Link';
import {useIntersectionObserver} from '../hooks/useIntersectionObserver';
import styles from './Providers.module.css';

const providers = [
  {name: 'hostname', time: '~400ns'},
  {name: 'user', time: '~650ns'},
  {name: 'load', time: '~550ns'},
  {name: 'uptime', time: '~660ns'},
  {name: 'aws', time: '<1µs'},
  {name: 'gcloud', time: '<1µs'},
  {name: 'terraform', time: '<1µs'},
  {name: 'python', time: '<1µs'},
  {name: 'kubecontext', time: 'cached'},
  {name: 'docker', time: 'cached'},
  {name: 'podman', time: 'cached'},
  {name: 'tools', time: 'cached'},
  {name: 'mise', time: 'cached'},
  {name: 'direnv', time: 'cached'},
  {name: 'brew', time: 'cached'},
  {name: 'network', time: '~2ms'},
  {name: 'battery', time: '~6ms'},
];

const gitFields = ['branch', 'dirty', 'staged', 'unstaged', 'ahead', 'behind', 'stash'];

export default function Providers(): JSX.Element {
  const [ref, isVisible] = useIntersectionObserver(0.1);

  return (
    <section className={`${styles.section} page`}>
      <div
        className={`${styles.container} ${isVisible ? styles.visible : ''}`}
        ref={ref as React.RefObject<HTMLDivElement>}
      >
        <h2 className={styles.heading}>36 built-in providers</h2>
        <p className={styles.subheading}>
          System, git, containers, cloud, package managers, and dev tools — computed once and shared.
        </p>
        <div className={styles.grid}>
          <div
            className={`${styles.card} ${styles.cardFeatured}`}
            style={{ animationDelay: '0ms' } as React.CSSProperties}
          >
            <div className={styles.cardFeaturedHeader}>
              <div className={styles.cardName}>git</div>
              <div className={styles.cardTime}>~5.6ms</div>
            </div>
            <div className={styles.cardFields}>
              {gitFields.map((f) => (
                <span key={f} className={styles.cardField}>{f}</span>
              ))}
            </div>
          </div>
          {providers.map((p, i) => (
            <div
              key={p.name}
              className={styles.card}
              style={{ animationDelay: `${(i + 1) * 30}ms` } as React.CSSProperties}
            >
              <div className={styles.cardName}>{p.name}</div>
              <div className={styles.cardTime}>{p.time}</div>
            </div>
          ))}
          <Link
            to="/docs/providers/built-in-providers"
            className={`${styles.card} ${styles.cardMore}`}
            style={{ animationDelay: `${(providers.length + 1) * 30}ms` } as React.CSSProperties}
          >
            <div className={styles.cardName}>+ 18 more &rarr;</div>
            <div className={styles.cardTime}>view all 36</div>
          </Link>
        </div>
        <div className={styles.dittiesBanner}>
          <div className={styles.dittiesCopy}>
            <span className={styles.dittiesTitle}>Extend beyond built-ins with ditties</span>
            <span className={styles.dittiesDesc}>
              Pull community providers, native plugins, and sister commands like{' '}
              <code>comb ui</code> with <code>comb ditty add</code>.
            </span>
          </div>
          <Link to="/docs/ditties/overview" className={styles.dittiesLink}>
            Explore ditties &rarr;
          </Link>
        </div>
      </div>
    </section>
  );
}
