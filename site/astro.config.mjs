import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  site: 'https://flock-community.github.io',
  base: '/flock-factory-tools',
  integrations: [
    starlight({
      title: 'Flock factory',
      description: 'Set up and use the Flock software factory.',
      social: [{ icon: 'github', label: 'GitHub', href: 'https://github.com/flock-community/flock-factory-tools' }],
      // Commands are there to be read before they are copied: none may run off the page.
      expressiveCode: { defaultProps: { wrap: true, frame: 'none' } },
      sidebar: [
        { label: 'Set up', items: ['install', 'first-project'] },
        { label: 'Use', items: ['first-ticket', 'answer', 'review-and-merge', 'when-it-fails'] },
        { label: 'Make it yours', items: ['teach', 'change-the-factory'] },
      ],
    }),
  ],
});
