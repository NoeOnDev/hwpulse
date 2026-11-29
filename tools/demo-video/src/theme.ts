// SPDX-License-Identifier: GPL-3.0-or-later

// Colours and type of the title cards and captions: the dark slate and the
// teal-to-green pulse of the app icon.
export const theme = {
  background: "#10171b",
  panel: "#1b252c",
  text: "#eef3f6",
  dim: "#9fb0bb",
  accent: "#3ad6c8",
  accent2: "#8ff0a4",
  font: "Inter, system-ui, sans-serif",
};

export const FPS = 30;

/** Frames a stretch of a take lasts once sped up. */
export const frames = (from: number, to: number, rate = 1) =>
  Math.round(((to - from) / rate) * FPS);
