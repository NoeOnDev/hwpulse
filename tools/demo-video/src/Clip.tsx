// SPDX-License-Identifier: GPL-3.0-or-later

import { Video } from "@remotion/media";
import { staticFile } from "remotion";
import { FPS } from "./theme";

/** A stretch of a recorded take, from `from` to `to` seconds of it. */
export const Clip: React.FC<{
  take: string;
  from: number;
  to: number;
  rate?: number;
}> = ({ take, from, to, rate = 1 }) => {
  return (
    <Video
      src={staticFile(`takes/${take}.mp4`)}
      trimBefore={Math.round(from * FPS)}
      trimAfter={Math.round(to * FPS)}
      playbackRate={rate}
      muted
      style={{ width: "100%", height: "100%" }}
    />
  );
};
