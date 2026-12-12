# Three days of improvements made our video encoder worse

On 28 November 2026 we compared nanocodec with the version we'd had three days earlier.
AI coding agents had spent those days trying ideas, running experiments and checking in
changes. For several of our fastest settings, we'd have been better off keeping Wednesday's code.

We had a detailed record of the experiments. The clue was a number missing from every one of them.

## How much time is a better picture worth?

Imagine a drone sending 30 frames a second over a poor connection. The encoder has about
33 milliseconds per frame on average. It can spend some of that time looking for parts of the
picture that moved since the last frame. Find a good match and it can tell the receiver where
to copy pixels from, then send a small correction.

Looking a little longer might find a better match. Should we do it?

One way to answer that is to ask what else we could buy with the same CPU time. We already
offer slower settings that spend more time looking for ways to save bits. If switching to
a slower setting saves more bits for the same cost, the clever new search is a poor deal.

We'd built a tool to make that trade-off explicit. It combined the change in compression
efficiency and the change in CPU time into one score. An agent could try an idea, run a
comparison and use the score to decide whether to keep it.

## Two ways to get a zero

A few days earlier we'd changed how the tools worked. One route through the system timed
the encoder automatically. Another let us run the timing separately and pass the results
back in. That was handy when we wanted to measure speed on a different machine.

The agents shifted to the second route. Here's the line that mattered when nobody supplied
the timing results.

```python
quality + k * (dcpu or 0.0)
```

`dcpu` was the change in CPU time. Python gave us exactly the same answer for “we measured
it and it took the same time” and “we have no idea how long it took.”

The tool still printed a verdict.

From 26 to 28 November we logged 941 experiment records, including unsuccessful trials.
**All 941 were missing the CPU cost in the score.**

The bug worked both ways. An idea that saved a few bits could look good however much it
slowed the encoder down. An idea that made the encoder much faster at a tiny cost in bits
could look like a loss. We'd given the agents a reason to discard exactly the kind of
change we wanted for our fastest settings.

## But we'd checked the speed

We had. There were separate timing runs, and some of the slowdowns looked small.
The choice of video turned out to matter.

Take the AV1 `faster` setting. Comparing releases 0.8.0 and 0.9.0 on an Intel machine,
we saw a 5% slowdown on one drone clip and a 29% slowdown on one video call.
The small sample we'd used to judge CPU cost didn't contain a single video call.

The broader comparison used the same 30 clips for each build, across a range of bitrates,
on both Intel and Arm machines. Several fast settings had lost ground on both machines.
Some slower settings had improved. If we'd only looked at AV1 `medium`, we'd have seen
almost no change.

We'd also let a change through while its timing run was still underway. In another case
we'd measured the cost and left it out of the decision. Fixing the arithmetic alone
would have left us free to make both mistakes again.

## What changed

We gave the tool a separate answer for experiments where it could only measure quality.
Those results are useful for exploring an idea, but they can't earn it a pass. We also
added an alert if timing data starts disappearing from the experiment log.

Today the normal comparison measures speed and quality on the same encodes. That takes
care of the problem where the quality test includes a video call and the speed test doesn't.

The agents could run hundreds of experiments between release comparisons. Each individual
report looked plausible. One cheap question about the whole day's work would have caught
the problem on the first evening.

**Of the 105 experiments we recorded today, how many included both measurements?**

Zero.

[Read the original investigation with the timing results and code history](analysis/front-regression-rca-2026-11-28.md)
