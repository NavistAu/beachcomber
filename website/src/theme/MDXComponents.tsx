import MDXComponents from '@theme-original/MDXComponents';
import GlossaryTerm from '@site/src/components/GlossaryTerm';
import ZoomableImage from '@site/src/components/ZoomableImage';

export default {
  ...MDXComponents,
  GlossaryTerm,
  img: ZoomableImage,
};
