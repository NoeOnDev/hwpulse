// SPDX-License-Identifier: GPL-3.0-or-later

import { linearTiming, TransitionSeries } from "@remotion/transitions";
import { fade } from "@remotion/transitions/fade";
import { Alerts, ALERTS_FRAMES } from "./Alerts";
import { EndCard } from "./EndCard";
import {
  BAR_MENU_FRAMES,
  BarMenu,
  CUSTOMIZE,
  Customize,
  PERIPHERALS,
  Peripherals,
  TERMINAL,
  Terminal,
  TOUR,
  Tour,
} from "./Scenes";
import { frames } from "./theme";
import { Title } from "./Title";

const FADE = 10;
const TITLE = 66;
const END = 105;
const length = (clip: { from: number; to: number; rate: number }) =>
  frames(clip.from, clip.to, clip.rate);

const SCENES: { name: string; frames: number; scene: React.FC }[] = [
  { name: "Title", frames: TITLE, scene: Title },
  { name: "Bar and menu", frames: BAR_MENU_FRAMES, scene: BarMenu },
  { name: "App tour", frames: length(TOUR), scene: Tour },
  { name: "Peripherals", frames: length(PERIPHERALS), scene: Peripherals },
  { name: "Customize", frames: length(CUSTOMIZE), scene: Customize },
  { name: "Alerts", frames: ALERTS_FRAMES, scene: Alerts },
  { name: "Terminal", frames: length(TERMINAL), scene: Terminal },
  { name: "End", frames: END, scene: EndCard },
];

/** Frames of the whole video: its scenes, less the fades they share. */
export const DEMO_FRAMES =
  SCENES.reduce((sum, scene) => sum + scene.frames, 0) -
  FADE * (SCENES.length - 1);

export const Demo: React.FC = () => {
  return (
    <TransitionSeries>
      {SCENES.flatMap(({ name, frames: duration, scene: Scene }, index) => [
        ...(index === 0
          ? []
          : [
              <TransitionSeries.Transition
                key={`fade-${name}`}
                presentation={fade()}
                timing={linearTiming({ durationInFrames: FADE })}
              />,
            ]),
        <TransitionSeries.Sequence
          key={name}
          name={name}
          durationInFrames={duration}
        >
          <Scene />
        </TransitionSeries.Sequence>,
      ])}
    </TransitionSeries>
  );
};
