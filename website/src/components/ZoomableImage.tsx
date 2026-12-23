import React, { useEffect, useState } from 'react';
import { createPortal } from 'react-dom';
import styles from './ZoomableImage.module.css';

type ImgProps = React.ImgHTMLAttributes<HTMLImageElement>;

export default function ZoomableImage({
  className,
  alt,
  width,
  height,
  ...rest
}: ImgProps): React.JSX.Element {
  const [open, setOpen] = useState(false);

  useEffect(() => {
    if (!open) return;
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === 'Escape') setOpen(false);
    };
    const prevOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    window.addEventListener('keydown', onKeyDown);
    return () => {
      document.body.style.overflow = prevOverflow;
      window.removeEventListener('keydown', onKeyDown);
    };
  }, [open]);

  const handleOpen = (e: React.MouseEvent<HTMLImageElement>) => {
    // Don't hijack tiny inline badges/icons or images wrapped in links.
    const el = e.currentTarget;
    if (el.closest('a') || (el.naturalWidth > 0 && el.naturalWidth < 80 && el.naturalHeight < 80)) {
      return;
    }
    setOpen(true);
  };

  return (
    <>
      <img
        {...rest}
        width={width}
        height={height}
        alt={alt}
        className={className ? `${styles.trigger} ${className}` : styles.trigger}
        onClick={handleOpen}
      />
      {open &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            className={styles.backdrop}
            role="dialog"
            aria-modal="true"
            aria-label={alt || 'Enlarged image'}
            onClick={() => setOpen(false)}
          >
            <button
              type="button"
              className={styles.close}
              aria-label="Close enlarged image"
              onClick={() => setOpen(false)}
            >
              ×
            </button>
            <img
              {...rest}
              alt={alt}
              className={styles.zoomed}
              onClick={(e) => {
                e.stopPropagation();
                setOpen(false);
              }}
            />
            {alt ? <div className={styles.caption}>{alt}</div> : null}
          </div>,
          document.body,
        )}
    </>
  );
}
