import * as prismThemes from './src/prismThemes';
import type {Config} from '@docusaurus/types';
import type * as Preset from '@docusaurus/preset-classic';
import remarkGlossary from './src/plugins/remarkGlossary';

// This runs in Node.js - Don't use client-side code here (browser APIs, JSX...)

const config: Config = {
  title: 'beachcomber',
  tagline: 'Obsessively fast µs cache engine. Lightspeed shells, reduced load. Store anything, automate everything.',
  favicon: 'img/favicon.svg',

  // Future flags, see https://docusaurus.io/docs/api/docusaurus-config#future
  future: {
    v4: true, // Improve compatibility with the upcoming Docusaurus v4
  },

  url: 'https://beachcomber.sh',
  baseUrl: '/',

  organizationName: 'NavistAu',
  projectName: 'beachcomber',

  trailingSlash: false,
  onBrokenLinks: 'throw',
  onBrokenAnchors: 'throw',

  // Control the <title> shown by link previews (Discord, Slack, Twitter).
  titleDelimiter: '·',

  // Static head tags for metadata Docusaurus doesn't emit automatically.
  // og:title, og:description, og:image, twitter:image, twitter:card, and the
  // page description are all derived from the Layout props / themeConfig.image.
  headTags: [
    {tagName: 'meta', attributes: {property: 'og:site_name', content: 'beachcomber'}},
    {tagName: 'meta', attributes: {property: 'og:type', content: 'website'}},
    {tagName: 'meta', attributes: {property: 'og:image:type', content: 'image/png'}},
    {tagName: 'meta', attributes: {property: 'og:image:width', content: '1200'}},
    {tagName: 'meta', attributes: {property: 'og:image:height', content: '630'}},
    {
      tagName: 'meta',
      attributes: {
        property: 'og:image:alt',
        content: 'beachcomber — obsessively fast µs cache engine. Lightspeed shells, reduced load. Store anything, automate everything.',
      },
    },
    // PNG favicon fallbacks for browsers that don't support SVG favicons
    // and for the Apple touch icon.
    {tagName: 'link', attributes: {rel: 'alternate icon', type: 'image/png', sizes: '32x32', href: '/img/favicon-32.png'}},
    {tagName: 'link', attributes: {rel: 'alternate icon', type: 'image/png', sizes: '64x64', href: '/img/favicon-64.png'}},
    {tagName: 'link', attributes: {rel: 'apple-touch-icon', sizes: '180x180', href: '/img/favicon-180.png'}},
    // Umami first-party tracker (renamed script, DNT on, scoped to prod domain)
    {
      tagName: 'script',
      attributes: {
        defer: 'true',
        src: 'https://stats.navist.com.au/s.js',
        'data-website-id': 'f1aec07f-0cf7-4ee5-9b69-f1060bc396c4',
        'data-do-not-track': 'true',
        'data-domains': 'beachcomber.sh',
      },
    },
    // Cloudflare Web Analytics beacon
    {
      tagName: 'script',
      attributes: {
        defer: 'true',
        src: 'https://static.cloudflareinsights.com/beacon.min.js',
        'data-cf-beacon': '{"token": "abe354cbd2964292a527d18635d2d484"}',
      },
    },
  ],

  markdown: {
    mermaid: true,
    hooks: {
      onBrokenMarkdownLinks: 'warn',
    },
  },

  themes: ['@docusaurus/theme-mermaid'],

  plugins: [
    [
      '@docusaurus/plugin-client-redirects',
      {
        redirects: [
          {from: '/docs', to: '/docs/getting-started/installation'},
          {from: '/docs/getting-started/quick-start', to: '/docs/getting-started/set-up'},
          {from: '/docs/getting-started/how-it-works', to: '/docs/internals/how-it-works'},
          {from: '/docs/getting-started/whats-available', to: '/docs/providers/built-in-providers'},
          {from: '/docs/reference/built-in-providers', to: '/docs/providers/built-in-providers'},
          {from: '/docs/reference/custom-providers', to: '/docs/custom-providers/overview'},
          {from: '/docs/reference/common-commands', to: '/docs/custom-providers/common-commands'},
          {from: '/docs/integrating/progress-bars-and-sparklines', to: '/docs/custom-providers/progress-bars-and-sparklines'},
          {from: '/docs/integrations/fast-shell', to: '/docs/integrations/shell/fast-shell'},
          {from: '/docs/integrations/shell-helpers', to: '/docs/integrations/shell/shell-helpers'},
          {from: '/docs/integrations/troubleshooting', to: '/docs/getting-started/troubleshooting'},
          {from: '/docs/concepts/providers', to: '/docs/providers/built-in-providers'},
          {from: '/docs/concepts/values-and-names', to: '/docs/concepts/one-tree-of-values'},
          {from: '/docs/concepts/where-values-come-from', to: '/docs/concepts/flow'},
        ],
      },
    ],
  ],

  clientModules: [
    './src/clientModules/footerScroll.ts',
  ],

  i18n: {
    defaultLocale: 'en',
    locales: ['en'],
  },

  presets: [
    [
      'classic',
      {
        docs: {
          sidebarPath: './sidebars.ts',
          remarkPlugins: [remarkGlossary],
        },
        blog: false,
        theme: {
          customCss: './src/css/custom.css',
        },
      } satisfies Preset.Options,
    ],
  ],

  themeConfig: {
    image: 'img/beachcomber-social-card.png',
    metadata: [
      {name: 'keywords', content: 'beachcomber, shell prompt, zsh, bash, starship, powerlevel10k, tmux, git, kubernetes, status bar, daemon, cache, Rust'},
    ],
    colorMode: {
      defaultMode: 'light',
      disableSwitch: false,
      respectPrefersColorScheme: true,
    },
    navbar: {
      title: 'beachcomber',
      logo: {
        alt: 'beachcomber logo',
        src: 'img/beachcomber-icon-light.svg',
        srcDark: 'img/beachcomber-icon-dark.svg',
      },
      items: [
        {
          type: 'docSidebar',
          sidebarId: 'docsSidebar',
          position: 'left',
          label: 'Docs',
        },
        {
          to: '/cove',
          label: 'Cove',
          position: 'left',
        },
        {
          type: 'docsVersionDropdown',
          position: 'right',
        },
        {
          href: 'https://github.com/NavistAu/beachcomber',
          label: 'GitHub',
          position: 'right',
        },
      ],
    },
    footer: {
      style: 'dark',
      links: [],
      copyright: 'beachcomber is a product of <a href="https://navist.com.au"><img src="/img/navist-logo.png" alt="Navist" style="height:20px;vertical-align:middle;position:relative;top:-2px;margin-left:4px" /></a> — a polymath technical consultancy. MIT License.',
    },
    prism: {
      theme: prismThemes.light,
      darkTheme: prismThemes.dark,
      additionalLanguages: ['bash', 'toml', 'shell-session', 'lua', 'ruby', 'ini', 'lisp'],
    },
    mermaid: {
      theme: { light: 'base', dark: 'base' },
      options: {
        fontFamily: "'JetBrains Mono', 'Source Sans 3', system-ui, sans-serif",
        flowchart: {
          curve: 'basis',
          padding: 16,
          nodeSpacing: 28,
          rankSpacing: 48,
          htmlLabels: true,
          useMaxWidth: true,
        },
      },
    },
  } satisfies Preset.ThemeConfig,
};

export default config;
