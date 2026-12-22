'use strict';

// Maintainer tool only. The desktop client embeds the generated UTF-8 data.
// From rose-offline-client: node src/rosebrowser_features/guide/export-catalog.cjs [--check]
const fs = require('node:fs');
const path = require('node:path');
const lessons = require('../../../../rosebrowser/client/js/gamedata/aruatutorials.js');
const destination = path.join(__dirname, 'lessons.en.json');
const json = JSON.stringify(lessons, null, 2) + '\n';

if (process.argv[2] === '--check') {
  if (fs.readFileSync(destination, 'utf8') !== json) {
    console.error('Desktop Fairy Tutorials catalog is out of sync; rerun without --check.');
    process.exitCode = 1;
  }
} else if (process.argv.length === 2) {
  fs.writeFileSync(destination, json);
} else {
  throw new Error('Expected no arguments or --check');
}
