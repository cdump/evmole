import { defineConfig, devices } from '@playwright/test';

function packedExample(name: string, port: number) {
  return {
    command: `npm --prefix ../examples/${name} run build && ` +
      `npm --prefix ../examples/vite run preview -- ../${name} --strictPort --port ${port}`,
    url: `http://localhost:${port}`,
  };
}

export default defineConfig({
  // npm test runs the Node suites with the repository's agent fixtures.
  testMatch: '**/main.test.js',
  projects: [
    {
      name: 'chromium',
      use: { ...devices['Desktop Chrome'] },
    },
    {
      name: 'firefox',
      use: { ...devices['Desktop Firefox'] },
    },
    {
      name: 'webkit',
      use: { ...devices['Desktop Safari'] },
    },
  ],
  webServer: [
    packedExample('vite', 4151),
    packedExample('webpack', 4152),

    // parcel preview
    {
      command: 'npm --prefix ../examples/parcel run start -- --port 4153',
      url: 'http://localhost:4153',
    },

    packedExample('parcel', 4154),

    // parcel_packageExports preview
    {
      command: 'npm --prefix ../examples/parcel_packageExports run start -- --port 4155',
      url: 'http://localhost:4155',
    },

    packedExample('parcel_packageExports', 4156),
    packedExample('esbuild', 4157),
  ]
});
