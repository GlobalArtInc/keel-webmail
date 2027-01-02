import { defineConfig, devices } from '@playwright/test';

const desktop = devices['Desktop Chrome'];

export default defineConfig({
  testDir: '.',
  testIgnore: ['letters/**', 'stand/**'],
  outputDir: 'test-results',
  forbidOnly: process.env['CI'] !== undefined,
  fullyParallel: true,
  reporter: 'list',
  timeout: 60_000,
  expect: { timeout: 10_000 },
  use: {
    locale: 'en-US',
    timezoneId: 'UTC',
    trace: 'retain-on-failure',
  },
  projects: [
    { name: 'wide', use: { ...desktop, viewport: { width: 1440, height: 900 } } },
    { name: 'narrow', use: { ...desktop, viewport: { width: 390, height: 844 } } },
  ],
});
