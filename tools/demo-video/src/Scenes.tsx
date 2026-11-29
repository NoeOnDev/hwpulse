// SPDX-License-Identifier: GPL-3.0-or-later

import {
  AbsoluteFill,
  Easing,
  interpolate,
  Series,
  useCurrentFrame,
} from "remotion";
import { Caption } from "./Caption";
import { Clip } from "./Clip";
import { frames, theme } from "./theme";

const fill = { background: theme.background };

/**
 * The top bar, its menu, and a row of the menu opening the app. Two
 * stretches of one take: the half second the app takes to start is cut.
 */
const BAR = { take: "t2-bar-menu-app", from: 0.9, to: 8.85, rate: 1.15 };
const APP_OPENS = { take: "t2-bar-menu-app", from: 9.35, to: 12.9, rate: 1.15 };
const BAR_FRAMES = frames(BAR.from, BAR.to, BAR.rate);
const APP_OPENS_FRAMES = frames(APP_OPENS.from, APP_OPENS.to, APP_OPENS.rate);
export const BAR_MENU_FRAMES = BAR_FRAMES + APP_OPENS_FRAMES;
export const BarMenu: React.FC = () => {
  const frame = useCurrentFrame();
  return (
    <AbsoluteFill style={fill}>
      <AbsoluteFill
        style={{
          transformOrigin: "100% 0%",
          scale: interpolate(
            frame,
            [0, 40, 62, BAR_FRAMES - 22, BAR_FRAMES],
            [1.7, 1.7, 1.18, 1.18, 1],
            {
              extrapolateLeft: "clamp",
              extrapolateRight: "clamp",
              easing: Easing.bezier(0.45, 0, 0.55, 1),
              output: "perceptual-scale",
            },
          ),
        }}
      >
        <Series>
          <Series.Sequence durationInFrames={BAR_FRAMES} name="Bar and menu">
            <Clip {...BAR} />
          </Series.Sequence>
          <Series.Sequence durationInFrames={APP_OPENS_FRAMES} name="App opens">
            <Clip {...APP_OPENS} />
          </Series.Sequence>
        </Series>
      </AbsoluteFill>
      <Caption from={4} to={46} side="left">
        Live values in the top bar
      </Caption>
      <Caption from={56} to={BAR_FRAMES - 26} side="left">
        One click: every component
      </Caption>
      <Caption from={BAR_FRAMES + 6} to={BAR_MENU_FRAMES - 4}>
        A row opens its page in the app
      </Caption>
    </AbsoluteFill>
  );
};

/** Processor, Overview, Graphics and Storage, one after another. */
export const TOUR = { take: "t4-tour", from: 0.5, to: 21.8, rate: 1.7 };
const tourFrame = (seconds: number) => frames(0.5, seconds, 1.7);
export const Tour: React.FC = () => {
  return (
    <AbsoluteFill style={fill}>
      <Clip {...TOUR} />
      <Caption from={4} to={tourFrame(4.0)}>
        Processor: every thread and every core
      </Caption>
      <Caption from={tourFrame(4.5)} to={tourFrame(9.7)}>
        Overview: one card per component
      </Caption>
      <Caption from={tourFrame(10.3)} to={tourFrame(14.7)}>
        Graphics: integrated and dedicated GPU
      </Caption>
      <Caption from={tourFrame(15.3)} to={tourFrame(21.8) - 4}>
        Storage: SSD health and wear
      </Caption>
    </AbsoluteFill>
  );
};

/**
 * Batteries of the peripherals and the settings of one of them. Zoomed on
 * the upper part of the page: the rows under it name the user's computers.
 */
export const PERIPHERALS = { take: "t5-peripherals", from: 0.4, to: 10.9, rate: 1.2 };
export const Peripherals: React.FC = () => {
  return (
    <AbsoluteFill style={fill}>
      <AbsoluteFill style={{ transformOrigin: "81.9% 16%", scale: 1.42 }}>
        <Clip {...PERIPHERALS} />
      </AbsoluteFill>
      <Caption from={4} to={112}>
        Peripherals: every battery in one list
      </Caption>
      <Caption from={122} to={frames(0.4, 10.9, 1.2) - 4}>
        Their settings too, saved on the device
      </Caption>
    </AbsoluteFill>
  );
};

/** Adding a metric to the top bar from the extension's preferences. */
export const CUSTOMIZE = { take: "t6-customize", from: 0.5, to: 15.9, rate: 1.5 };
export const Customize: React.FC = () => {
  return (
    <AbsoluteFill style={fill}>
      <Clip {...CUSTOMIZE} />
      <Caption from={4} to={frames(0.5, 6.6, 1.5)}>
        Make the top bar yours
      </Caption>
      <Caption from={frames(0.5, 7.0, 1.5)} to={frames(0.5, 15.9, 1.5) - 4}>
        Add any metric: it shows up at once
      </Caption>
    </AbsoluteFill>
  );
};

/** `hwpulse watch` in a terminal. */
export const TERMINAL = { take: "t8-terminal", from: 0.7, to: 9.8, rate: 1.5 };
export const Terminal: React.FC = () => {
  return (
    <AbsoluteFill style={fill}>
      <AbsoluteFill style={{ transformOrigin: "46.9% 30.6%", scale: 1.25 }}>
        <Clip {...TERMINAL} />
      </AbsoluteFill>
      <Caption from={4} to={frames(0.7, 9.8, 1.5) - 4}>
        The same data in your terminal
      </Caption>
    </AbsoluteFill>
  );
};
