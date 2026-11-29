// SPDX-License-Identifier: GPL-3.0-or-later

import { AbsoluteFill, Easing, interpolate, useCurrentFrame } from "remotion";
import { theme } from "./theme";

/**
 * A line of text over the lower part of the frame, from frame `from` to
 * `to` of its scene. It fades and rises in, and fades out.
 */
export const Caption: React.FC<{
  from: number;
  to: number;
  /** Where along the bottom: in the middle, or at the left when the
   * subject of the scene is on the right. */
  side?: "center" | "left";
  children: React.ReactNode;
}> = ({ from, to, side = "center", children }) => {
  const frame = useCurrentFrame();
  if (frame < from || frame > to) {
    return null;
  }
  return (
    <AbsoluteFill
      style={{
        justifyContent: "flex-end",
        alignItems: side === "left" ? "flex-start" : "center",
        paddingLeft: side === "left" ? 64 : 0,
        paddingBottom: 44,
        pointerEvents: "none",
      }}
    >
      <div
        style={{
          fontFamily: theme.font,
          fontSize: 34,
          fontWeight: 650,
          letterSpacing: -0.3,
          color: theme.text,
          background: "rgba(13, 19, 23, 0.88)",
          border: "1px solid rgba(58, 214, 200, 0.45)",
          borderRadius: 18,
          padding: "14px 30px",
          boxShadow: "0 12px 40px rgba(0, 0, 0, 0.55)",
          opacity: interpolate(
            frame,
            [from, from + 8, to - 8, to],
            [0, 1, 1, 0],
            { extrapolateLeft: "clamp", extrapolateRight: "clamp" },
          ),
          translate: interpolate(frame, [from, from + 10], ["0px 14px", "0px 0px"], {
            extrapolateLeft: "clamp",
            extrapolateRight: "clamp",
            easing: Easing.bezier(0.16, 1, 0.3, 1),
          }),
        }}
      >
        {children}
      </div>
    </AbsoluteFill>
  );
};
