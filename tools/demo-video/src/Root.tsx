// SPDX-License-Identifier: GPL-3.0-or-later

import { Composition } from "remotion";
import { Demo, DEMO_FRAMES } from "./Demo";
import { FPS } from "./theme";

export const RemotionRoot: React.FC = () => {
  return (
    <Composition
      id="HwPulseDemo"
      component={Demo}
      durationInFrames={DEMO_FRAMES}
      fps={FPS}
      width={1280}
      height={720}
    />
  );
};
