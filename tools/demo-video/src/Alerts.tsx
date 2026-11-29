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

/**
 * The alert rules in the preferences, with the threshold of one of them,
 * then a real notification of the daemon. They are two takes: the
 * notification comes a minute after its rule starts to be met, and the
 * daemon does not repeat it within ten minutes.
 */
export const ALERTS_RULES = { take: "t7-rules", from: 0.4, to: 10.8, rate: 1.4 };
/** Slowed down: the banner stays on screen a little over a second there. */
export const ALERTS_NOTICE = { take: "t7-notice", from: 1.3, to: 2.3, rate: 0.4 };
const RULES = frames(ALERTS_RULES.from, ALERTS_RULES.to, ALERTS_RULES.rate);
const NOTICE = frames(ALERTS_NOTICE.from, ALERTS_NOTICE.to, ALERTS_NOTICE.rate);
export const ALERTS_FRAMES = RULES + NOTICE;

const Notice: React.FC = () => {
  const frame = useCurrentFrame();
  return (
    <AbsoluteFill
      style={{
        // Over the banner, and clear of the sidebar at the left.
        transformOrigin: "62% 0%",
        scale: interpolate(frame, [0, 26], [1, 1.5], {
          extrapolateRight: "clamp",
          easing: Easing.bezier(0.45, 0, 0.55, 1),
          output: "perceptual-scale",
        }),
      }}
    >
      <Clip {...ALERTS_NOTICE} />
    </AbsoluteFill>
  );
};

export const Alerts: React.FC = () => {
  return (
    <AbsoluteFill style={{ background: theme.background }}>
      <Series>
        <Series.Sequence durationInFrames={RULES} name="Rules">
          <Clip {...ALERTS_RULES} />
        </Series.Sequence>
        <Series.Sequence durationInFrames={NOTICE} name="Notification">
          <Notice />
        </Series.Sequence>
      </Series>
      <Caption from={4} to={RULES - 4}>
        Alerts with thresholds you choose
      </Caption>
      <Caption from={RULES + 6} to={RULES + NOTICE - 4}>
        The daemon notifies you, app open or not
      </Caption>
    </AbsoluteFill>
  );
};
