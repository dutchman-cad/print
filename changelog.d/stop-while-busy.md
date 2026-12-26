### Command line and install

- Stop can be confirmed while a printer is busy, such as heating, or in error with a live job,
  including during a Duet tool change and when the job's name is not reported. It still goes out
  if the same job changes state after you confirm.
- With no print to stop, Stop says why and that nothing was sent, instead of asking for a bed
  check or saying the job changed.
- When a Duet does not pause in time, Stop says that the pause was sent and may still take effect.
