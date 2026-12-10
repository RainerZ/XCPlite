

// Sleeps in the spans which simulate work: spans of milliseconds and a moderate data rate (about 10000 span samples per second),
// for a view which is easy to follow in a Gantt chart (Perfetto) or in CANape
// Comment out for a performance test: the spans then show the real execution times, with up to several million samples per second
// #define OPTION_SIMULATE_WORK
