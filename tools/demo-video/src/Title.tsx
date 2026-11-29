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

/** Opening card: the icon, the name and what it is. */
export const Title: React.FC = () => {
  const frame = useCurrentFrame();
  return (
    <AbsoluteFill
      style={{
        background: `radial-gradient(circle at 50% 38%, #1d2a33 0%, ${theme.background} 62%)`,
        alignItems: "center",
        justifyContent: "center",
        fontFamily: theme.font,
        color: theme.text,
      }}
    >
      <Img
        src={staticFile("icon.svg")}
        style={{
          width: 190,
          height: 190,
          scale: interpolate(frame, [0, 18], [0.82, 1], {
            extrapolateRight: "clamp",
            easing: Easing.bezier(0.16, 1, 0.3, 1),
            output: "perceptual-scale",
          }),
          opacity: interpolate(frame, [0, 10], [0, 1], {
            extrapolateRight: "clamp",
          }),
        }}
      />
      <div
        style={{
          fontSize: 104,
          fontWeight: 750,
          letterSpacing: -3,
          marginTop: 14,
          opacity: interpolate(frame, [8, 20], [0, 1], {
            extrapolateLeft: "clamp",
            extrapolateRight: "clamp",
          }),
          translate: interpolate(frame, [8, 22], ["0px 18px", "0px 0px"], {
            extrapolateLeft: "clamp",
            extrapolateRight: "clamp",
            easing: Easing.bezier(0.16, 1, 0.3, 1),
          }),
        }}
      >
        HwPulse
      </div>
      <div
        style={{
          fontSize: 40,
          fontWeight: 500,
          color: theme.dim,
          marginTop: 6,
          opacity: interpolate(frame, [18, 32], [0, 1], {
            extrapolateLeft: "clamp",
            extrapolateRight: "clamp",
          }),
        }}
      >
        Your hardware at a glance, on GNOME
      </div>
    </AbsoluteFill>
  );
};
