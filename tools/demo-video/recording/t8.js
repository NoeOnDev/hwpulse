// SPDX-License-Identifier: GPL-3.0-or-later

await demo.wait(900);
await demo.type('hwpulse watch', 95);
await demo.wait(500);
demo.key(0xff0d);
await demo.wait(6500);
