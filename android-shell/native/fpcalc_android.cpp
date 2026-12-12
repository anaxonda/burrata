// Minimal fpcalc for Android: decodes with the shared (LGPL) libav* build and fingerprints with
// Chromaprint. CLI: fpcalc -version | fpcalc -json [-length N] FILE
// Output matches the desktop helper's JSON: {"duration": <seconds, 2 decimals like fpcalc 1.5>, "fingerprint": "<compressed>"}.
#include <chromaprint.h>
extern "C" {
#include <libavcodec/avcodec.h>
#include <libavformat/avformat.h>
#include <libavutil/channel_layout.h>
#include <libavutil/opt.h>
#include <libswresample/swresample.h>
}
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <vector>

static int fail(const char *what) {
  std::fprintf(stderr, "ERROR: %s\n", what);
  return 2;
}

int main(int argc, char **argv) {
  const char *path = nullptr;
  double max_seconds = 120.0;
  bool json = false;
  for (int i = 1; i < argc; i++) {
    if (!std::strcmp(argv[i], "-version")) {
      std::printf("fpcalc version %s (burrata android)\n", chromaprint_get_version());
      return 0;
    } else if (!std::strcmp(argv[i], "-json")) {
      json = true;
    } else if (!std::strcmp(argv[i], "-length") && i + 1 < argc) {
      max_seconds = std::atof(argv[++i]);
    } else if (argv[i][0] != '-') {
      path = argv[i];
    }
  }
  if (!path || !json) return fail("usage: fpcalc -json [-length N] FILE");
  av_log_set_level(AV_LOG_ERROR);

  AVFormatContext *fmt = nullptr;
  if (avformat_open_input(&fmt, path, nullptr, nullptr) < 0) return fail("cannot open input");
  if (avformat_find_stream_info(fmt, nullptr) < 0) return fail("cannot read stream info");
  const AVCodec *codec = nullptr;
  int stream = av_find_best_stream(fmt, AVMEDIA_TYPE_AUDIO, -1, -1, &codec, 0);
  if (stream < 0 || !codec) return fail("no audio stream");
  AVCodecContext *dec = avcodec_alloc_context3(codec);
  avcodec_parameters_to_context(dec, fmt->streams[stream]->codecpar);
  if (avcodec_open2(dec, codec, nullptr) < 0) return fail("cannot open decoder");

  const int rate = dec->sample_rate;
  SwrContext *swr = nullptr;
  AVChannelLayout mono = AV_CHANNEL_LAYOUT_MONO;
  if (swr_alloc_set_opts2(&swr, &mono, AV_SAMPLE_FMT_S16, rate, &dec->ch_layout, dec->sample_fmt, rate, 0, nullptr) < 0 ||
      swr_init(swr) < 0)
    return fail("cannot set up the resampler");

  ChromaprintContext *cp = chromaprint_new(CHROMAPRINT_ALGORITHM_DEFAULT);
  chromaprint_start(cp, rate, 1);
  double duration = fmt->duration > 0 ? fmt->duration / (double)AV_TIME_BASE : 0.0;
  long long budget = (long long)(max_seconds * rate), fed = 0;
  AVPacket *pkt = av_packet_alloc();
  AVFrame *frame = av_frame_alloc();
  std::vector<int16_t> out;
  auto feed = [&](AVFrame *f) {
    int max_out = swr_get_out_samples(swr, f ? f->nb_samples : 0);
    out.resize(max_out > 0 ? max_out : 4096);
    uint8_t *dst = (uint8_t *)out.data();
    int n = swr_convert(swr, &dst, (int)out.size(), f ? (const uint8_t **)f->extended_data : nullptr, f ? f->nb_samples : 0);
    if (n > 0 && fed < budget) {
      long long take = n;
      if (fed + take > budget) take = budget - fed;
      chromaprint_feed(cp, out.data(), (int)take);
      fed += take;
    }
  };
  while (fed < budget && av_read_frame(fmt, pkt) >= 0) {
    if (pkt->stream_index == stream && avcodec_send_packet(dec, pkt) >= 0) {
      while (fed < budget && avcodec_receive_frame(dec, frame) >= 0) feed(frame);
    }
    av_packet_unref(pkt);
  }
  // Flush the decoder and the resampler (a truncated container still yields what was decoded).
  avcodec_send_packet(dec, nullptr);
  while (fed < budget && avcodec_receive_frame(dec, frame) >= 0) feed(frame);
  feed(nullptr);

  chromaprint_finish(cp);
  char *fingerprint = nullptr;
  if (!chromaprint_get_fingerprint(cp, &fingerprint) || !fingerprint) return fail("no fingerprint");
  if (duration <= 0.0) duration = (double)fed / rate;
  std::printf("{\"duration\": %.2f, \"fingerprint\": \"%s\"}\n", duration, fingerprint);
  chromaprint_dealloc(fingerprint);
  return 0;
}
