// SPDX-License-Identifier: GPL-3.0-or-later

import {
  AbsoluteFill,
  Easing,
  Img,
  interpolate,
  staticFile,
  useCurrentFrame,
} from "remotion";
import { theme } from "./theme";

const PARTS = ["Extension", "App", "CLI"];

/** Closing card: the three parts, installable on their own, and the address. */
export const EndCard: React.FC = () => {
  const frame = useCurrentFrame();
  return (
    <AbsoluteFill
      style={{
        background: `radial-gradient(circle at 50% 40%, #1d2a33 0%, ${theme.background} 62%)`,
        alignItems: "center",
        justifyContent: "center",
        fontFamily: theme.font,
        color: theme.text,
      }}
    >
      <Img src={staticFile("icon.svg")} style={{ width: 120, height: 120 }} />
      <div
        style={{
          fontSize: 62,
          fontWeight: 720,
          letterSpacing: -1.5,
          marginTop: 18,
          opacity: interpolate(frame, [0, 12], [0, 1], {
            extrapolateRight: "clamp",
          }),
        }}
      >
        Install only what you need
      </div>
      <div style={{ display: "flex", gap: 22, marginTop: 30 }}>
        {PARTS.map((part, index) => (
          <div
            key={part}
            style={{
              fontSize: 40,
              fontWeight: 650,
              padding: "12px 34px",
              borderRadius: 16,
              background: theme.panel,
              border: `2px solid ${theme.accent}`,
              opacity: interpolate(
                frame,
                [10 + index * 6, 20 + index * 6],
                [0, 1],
                { extrapolateLeft: "clamp", extrapolateRight: "clamp" },
              ),
              translate: interpolate(
                frame,
                [10 + index * 6, 24 + index * 6],
                ["0px 16px", "0px 0px"],
                {
                  extrapolateLeft: "clamp",
                  extrapolateRight: "clamp",
                  easing: Easing.bezier(0.16, 1, 0.3, 1),
                },
              ),
            }}
          >
            {part}
          </div>
        ))}
      </div>
      <div
        style={{
          fontSize: 36,
          fontWeight: 500,
          color: theme.dim,
          marginTop: 44,
          opacity: interpolate(frame, [34, 48], [0, 1], {
            extrapolateLeft: "clamp",
            extrapolateRight: "clamp",
          }),
        }}
      >
        github.com/NoeOnDev/hwpulse
      </div>
    </AbsoluteFill>
  );
};
