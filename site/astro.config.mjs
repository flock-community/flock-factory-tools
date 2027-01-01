import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  site: 'https://flock-community.github.io',
  base: '/flock-factory-tools',
  integrations: [
    starlight({
      title: 'Flock factory',
      description: 'Set up and use the Flock software factory.',
      logo: { src: './src/assets/logo.svg' },
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/flock-community/flock-factory-tools' }],
      customCss: [
        '@fontsource-variable/dm-sans',
        '@fontsource-variable/funnel-display',
        '@fontsource-variable/jetbrains-mono',
        './src/styles/theme.css',
      ],
      components: { ThemeProvider: './src/components/OneTheme.astro', ThemeSelect: './src/components/OneTheme.astro' },
      // Commands are there to be read before they are copied: none may run off the page.
      expressiveCode: { themes: ['vitesse-dark'], defaultProps: { wrap: true, frame: 'none' } },
      sidebar: [
        { label: 'Set up', items: ['install', 'install-mac', 'first-project'] },
        { label: 'Use', items: ['first-ticket', 'follow', 'answer', 'review-and-merge', 'when-it-fails'] },
        { label: 'Make it yours', items: ['how-it-works', 'teach', 'change-the-factory'] },
      ],
    }),
  ],
});
