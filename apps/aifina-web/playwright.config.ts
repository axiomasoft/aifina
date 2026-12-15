import {defineConfig} from '@playwright/test';

export default defineConfig({
  testDir: 'tests/playwright',
  outputDir: 'node_modules/.playwright-results',
  use: {baseURL: 'http://127.0.0.1:4189', viewport:{width:1366,height:768}},
  webServer: {command:'vite preview --host 127.0.0.1 --port 4189 --strictPort', port:4189},
});
