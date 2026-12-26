package com.recordlabs.rust

import android.graphics.ImageFormat
import android.media.Image
import android.media.MediaCodec
import android.media.MediaCodecInfo
import android.media.MediaCodecList
import android.media.MediaExtractor
import android.media.MediaFormat
import android.util.Log
import java.nio.ByteBuffer
import java.nio.ByteOrder
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.atomic.AtomicBoolean
import java.util.concurrent.atomic.AtomicLong

object VideoFrameDecoder {
    private const val TAG = "RecordLabs/Video"
    private const val PACKET_MAGIC_I420 = 0x30323449
    private val nextHandle = AtomicLong(1L)
    private val instances = ConcurrentHashMap<Long, Instance>()

    fun start(
        url: String,
        ua: String,
        maxW: Int,
        maxH: Int,
        baseMs: Long,
        startMs: Long,
        seekKeyframe: Boolean,
        targetFps: Int,
        loop: Boolean
    ): Long {
        if (url.isBlank()) return 0L
        val id = nextHandle.getAndIncrement()
        val inst = Instance(
            id = id,
            url = url,
            userAgent = ua,
            maxW = maxW.coerceIn(64, 1920),
            maxH = maxH.coerceIn(64, 1080),
            baseMs = baseMs.coerceAtLeast(0L),
            startMs = startMs.coerceAtLeast(0L),
            seekKeyframe = seekKeyframe,
            targetFps = targetFps.coerceIn(12, 30),
            loop = loop
        )
        instances[id] = inst
        inst.start()
        return id
    }

    fun pollFrame(handle: Long): ByteArray? = instances[handle]?.frames?.poll()

    fun seek(handle: Long, ms: Long) {
        instances[handle]?.requestSeek(ms.coerceAtLeast(0L))
    }

    fun setPaused(handle: Long, paused: Boolean) {
        instances[handle]?.paused?.set(paused)
    }

    fun isEof(handle: Long): Boolean = instances[handle]?.eof?.get() ?: true

    fun stop(handle: Long) {
        instances.remove(handle)?.close()
    }

    private class Instance(
        val id: Long,
        val url: String,
        val userAgent: String,
        val maxW: Int,
        val maxH: Int,
        val baseMs: Long,
        val startMs: Long,
        val seekKeyframe: Boolean,
        val targetFps: Int,
        val loop: Boolean
    ) {
        val paused = AtomicBoolean(false)
        val eof = AtomicBoolean(false)
        private val closed = AtomicBoolean(false)
        private val seekTargetMs = AtomicLong(-1L)
        val frames = LinkedBlockingQueue<ByteArray>(3)
        private var worker: Thread? = null
        private var rowScratch = ByteArray(4096)

        fun requestSeek(ms: Long) {
            seekTargetMs.set(ms)
        }

        fun start() {
            worker = Thread({ decodeLoop() }, "rl-mediacodec-$id").apply {
                isDaemon = true
                start()
            }
        }

        fun close() {
            closed.set(true)
            worker?.interrupt()
            frames.clear()
        }

        private fun scratchFor(len: Int): ByteArray {
            if (rowScratch.size < len) {
                rowScratch = ByteArray(len)
            }
            return rowScratch
        }

        private fun decodeLoop() {
            var extractor: MediaExtractor? = null
            var codec: MediaCodec? = null
            try {
                val ex = MediaExtractor()
                extractor = ex
                if (url.startsWith("http://", ignoreCase = true) ||
                    url.startsWith("https://", ignoreCase = true)
                ) {
                    val headers = if (userAgent.isNotBlank()) {
                        mapOf("User-Agent" to userAgent)
                    } else {
                        emptyMap()
                    }
                    ex.setDataSource(url, headers)
                } else {
                    ex.setDataSource(url)
                }

                var videoTrack = -1
                var format: MediaFormat? = null
                for (i in 0 until ex.trackCount) {
                    val fmt = ex.getTrackFormat(i)
                    val mime = fmt.getString(MediaFormat.KEY_MIME) ?: ""
                    if (mime.startsWith("video/")) {
                        videoTrack = i
                        format = fmt
                        break
                    }
                }
                if (videoTrack < 0 || format == null) {
                    Log.w(TAG, "No video track found for $url")
                    eof.set(true)
                    return
                }
                ex.selectTrack(videoTrack)
                if (seekKeyframe && startMs > 0L) {
                    ex.seekTo(startMs * 1000L, MediaExtractor.SEEK_TO_CLOSEST_SYNC)
                }

                val mime = format.getString(MediaFormat.KEY_MIME) ?: "video/avc"
                Log.i(TAG, "Starting decoder mime=$mime loop=$loop max=${maxW}x${maxH} url=${url.take(96)}")
                val mc = createAndConfigureCodec(mime, format, ex, videoTrack)
                codec = mc
                mc.start()

                val minIntervalUs = 1_000_000L / targetFps.toLong()
                val info = MediaCodec.BufferInfo()
                var inputDone = false
                var firstSrcPtsUs: Long? = null
                var loopOffsetMs = 0L
                var lastOutPtsMs = Long.MIN_VALUE
                var lastEmittedSrcUs = Long.MIN_VALUE

                while (!closed.get()) {
                    val seekReq = seekTargetMs.getAndSet(-1L)
                    if (seekReq >= 0L) {
                        frames.clear()
                        ex.seekTo(seekReq * 1000L, MediaExtractor.SEEK_TO_CLOSEST_SYNC)
                        mc.flush()
                        inputDone = false
                        firstSrcPtsUs = null
                        lastEmittedSrcUs = Long.MIN_VALUE
                        eof.set(false)
                    }

                    if ((frames.size >= 3) || (paused.get() && frames.isNotEmpty())) {
                        try {
                            Thread.sleep(12L)
                        } catch (_: InterruptedException) {
                            break
                        }
                        continue
                    }

                    if (!inputDone) {
                        val inIdx = mc.dequeueInputBuffer(4_000L)
                        if (inIdx >= 0) {
                            val buf = mc.getInputBuffer(inIdx)
                            if (buf != null) {
                                val sampleSize = ex.readSampleData(buf, 0)
                                if (sampleSize < 0) {
                                    mc.queueInputBuffer(
                                        inIdx,
                                        0,
                                        0,
                                        0L,
                                        MediaCodec.BUFFER_FLAG_END_OF_STREAM
                                    )
                                    inputDone = true
                                } else {
                                    val sampleTime = ex.sampleTime.coerceAtLeast(0L)
                                    mc.queueInputBuffer(inIdx, 0, sampleSize, sampleTime, 0)
                                    ex.advance()
                                }
                            }
                        }
                    }

                    val outIdx = mc.dequeueOutputBuffer(info, 4_000L)
                    if (outIdx >= 0) {
                        val isEos = (info.flags and MediaCodec.BUFFER_FLAG_END_OF_STREAM) != 0
                        val hasFrame =
                            info.size > 0 && (info.flags and MediaCodec.BUFFER_FLAG_CODEC_CONFIG) == 0

                        var packet: ByteArray? = null
                        if (hasFrame && !closed.get()) {
                            val ptsUs = info.presentationTimeUs
                            if (firstSrcPtsUs == null) {
                                firstSrcPtsUs = ptsUs
                            }
                            val firstUs = firstSrcPtsUs ?: ptsUs
                            var ptsMs = if (loop) {
                                loopOffsetMs + ((ptsUs - firstUs).coerceAtLeast(0L) / 1000L)
                            } else if (baseMs > 0L && firstUs < 1_000_000L) {
                                baseMs + (ptsUs / 1000L)
                            } else {
                                ptsUs / 1000L
                            }
                            if (ptsMs <= lastOutPtsMs) {
                                ptsMs = lastOutPtsMs + 1L
                            }

                            val preRollSkip = !loop && startMs > baseMs + 40L && ptsMs + 40L < startMs
                            val fpsSkip = !preRollSkip &&
                                lastEmittedSrcUs != Long.MIN_VALUE &&
                                ptsUs >= lastEmittedSrcUs &&
                                (ptsUs - lastEmittedSrcUs) < (minIntervalUs - 4_000L)

                            if (!preRollSkip && !fpsSkip) {
                                val outFmt = mc.outputFormat
                                val bt709 = isBt709(outFmt)
                                packet = extractI420Packet(mc, outIdx, outFmt, bt709, ptsMs)
                                if (packet != null) {
                                    lastOutPtsMs = ptsMs
                                    lastEmittedSrcUs = ptsUs
                                }
                            }
                        }

                        mc.releaseOutputBuffer(outIdx, false)
                        if (packet != null && !closed.get()) {
                            while (frames.remainingCapacity() == 0) {
                                frames.poll()
                            }
                            frames.offer(packet)
                        }

                        if (isEos) {
                            if (loop && !closed.get()) {
                                ex.seekTo(0L, MediaExtractor.SEEK_TO_CLOSEST_SYNC)
                                mc.flush()
                                inputDone = false
                                val bump = if (lastOutPtsMs > loopOffsetMs) {
                                    lastOutPtsMs + 33L
                                } else {
                                    loopOffsetMs + 33L
                                }
                                loopOffsetMs = bump
                                firstSrcPtsUs = null
                                lastEmittedSrcUs = Long.MIN_VALUE
                                eof.set(false)
                            } else {
                                eof.set(true)
                                break
                            }
                        }
                    }
                }
            } catch (t: Throwable) {
                if (!closed.get()) {
                    Log.w(TAG, "Video decode error for $url: ${t.message}", t)
                }
                eof.set(true)
            } finally {
                try { codec?.stop() } catch (_: Throwable) {}
                try { codec?.release() } catch (_: Throwable) {}
                try { extractor?.release() } catch (_: Throwable) {}
            }
        }

        private fun createAndConfigureCodec(
            mime: String,
            format: MediaFormat,
            ex: MediaExtractor,
            videoTrack: Int
        ): MediaCodec {
            var lastErr: Throwable? = null
            try {
                val mc = MediaCodec.createDecoderByType(mime)
                val configured = try {
                    format.setInteger(
                        MediaFormat.KEY_COLOR_FORMAT,
                        MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible
                    )
                    mc.configure(format, null, null, 0)
                    true
                } catch (_: Throwable) {
                    false
                }
                if (!configured) {
                    mc.configure(ex.getTrackFormat(videoTrack), null, null, 0)
                }
                Log.i(TAG, "Configured default codec ${mc.name} for $mime")
                return mc
            } catch (t: Throwable) {
                lastErr = t
                Log.w(TAG, "Default codec failed for $mime: ${t.message}; trying software fallback")
            }

            val list = MediaCodecList(MediaCodecList.REGULAR_CODECS).codecInfos
            for (info in list) {
                if (info.isEncoder) continue
                val isSw = try {
                    if (android.os.Build.VERSION.SDK_INT >= 29) info.isSoftwareOnly else false
                } catch (_: Throwable) {
                    false
                } || info.name.startsWith("c2.android.") || info.name.startsWith("OMX.google.")
                if (!isSw) continue
                if (!info.supportedTypes.any { it.equals(mime, ignoreCase = true) }) continue
                try {
                    val mc = MediaCodec.createByCodecName(info.name)
                    try {
                        val swFmt = ex.getTrackFormat(videoTrack)
                        swFmt.setInteger(
                            MediaFormat.KEY_COLOR_FORMAT,
                            MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Flexible
                        )
                        mc.configure(swFmt, null, null, 0)
                    } catch (_: Throwable) {
                        mc.configure(ex.getTrackFormat(videoTrack), null, null, 0)
                    }
                    Log.i(TAG, "Configured software fallback codec ${info.name} for $mime")
                    return mc
                } catch (t: Throwable) {
                    lastErr = t
                }
            }
            throw (lastErr ?: IllegalStateException("No decoder available for $mime"))
        }

        private fun isBt709(fmt: MediaFormat): Boolean {
            return try {
                fmt.containsKey(MediaFormat.KEY_COLOR_STANDARD) &&
                    fmt.getInteger(MediaFormat.KEY_COLOR_STANDARD) == MediaFormat.COLOR_STANDARD_BT709
            } catch (_: Throwable) {
                false
            }
        }

        private fun fitOutDims(srcW: Int, srcH: Int): Pair<Int, Int> {
            val scale = minOf(
                maxW.toFloat() / srcW.coerceAtLeast(2),
                maxH.toFloat() / srcH.coerceAtLeast(2),
                1.0f
            )
            val ow = ((srcW * scale).toInt() and 0x7FFFFFFE).coerceAtLeast(2)
            val oh = ((srcH * scale).toInt() and 0x7FFFFFFE).coerceAtLeast(2)
            return ow to oh
        }

        private fun extractI420Packet(
            mc: MediaCodec,
            outIdx: Int,
            outFmt: MediaFormat,
            bt709: Boolean,
            ptsMs: Long
        ): ByteArray? {
            var img: Image? = null
            try {
                img = mc.getOutputImage(outIdx)
            } catch (_: Throwable) {
            }
            if (img != null) {
                try {
                    return imageToI420Packet(img, bt709, ptsMs)
                } finally {
                    try { img.close() } catch (_: Throwable) {}
                }
            }
            val buf = try {
                mc.getOutputBuffer(outIdx)
            } catch (_: Throwable) {
                null
            } ?: return null
            return bufferToI420Packet(buf, outFmt, bt709, ptsMs)
        }

        private fun writeHeader(
            out: ByteArray,
            srcW: Int,
            srcH: Int,
            outW: Int,
            outH: Int,
            bt709: Boolean,
            ptsMs: Long
        ) {
            ByteBuffer.wrap(out, 0, 32).order(ByteOrder.LITTLE_ENDIAN)
                .putInt(PACKET_MAGIC_I420)
                .putInt(srcW)
                .putInt(srcH)
                .putInt(outW)
                .putInt(outH)
                .putInt(if (bt709) 1 else 0)
                .putLong(ptsMs)
        }

        private fun copyPlaneSlice(
            src: ByteBuffer,
            basePos: Int,
            rowStride: Int,
            pixelStride: Int,
            xOffset: Int,
            yOffset: Int,
            width: Int,
            height: Int,
            out: ByteArray,
            dstStart: Int
        ): Int {
            var dstOffset = dstStart
            val limit = src.limit()
            if (pixelStride == 1) {
                for (r in 0 until height) {
                    val rowStart = basePos + (yOffset + r) * rowStride + xOffset
                    if (rowStart >= limit) break
                    val avail = (limit - rowStart).coerceAtMost(width)
                    src.position(rowStart)
                    src.get(out, dstOffset, avail)
                    dstOffset += width
                }
            } else {
                val span = (width - 1) * pixelStride + 1
                val scratch = scratchFor(span)
                for (r in 0 until height) {
                    val rowStart = basePos + (yOffset + r) * rowStride + xOffset * pixelStride
                    if (rowStart >= limit) break
                    val avail = (limit - rowStart).coerceAtMost(span)
                    src.position(rowStart)
                    src.get(scratch, 0, avail)
                    var d = dstOffset
                    var x = 0
                    while (x < width) {
                        val sIdx = x * pixelStride
                        out[d++] = if (sIdx < avail) scratch[sIdx] else 0
                        x++
                    }
                    dstOffset += width
                }
            }
            return dstStart + width * height
        }

        private fun imageToI420Packet(img: Image, bt709: Boolean, ptsMs: Long): ByteArray? {
            if (img.format != ImageFormat.YUV_420_888 || img.planes.size < 3) return null
            val crop = img.cropRect
            val cw = (crop.width() and 0x7FFFFFFE).coerceAtLeast(2)
            val ch = (crop.height() and 0x7FFFFFFE).coerceAtLeast(2)
            val x0 = (crop.left and 0x7FFFFFFE).coerceAtLeast(0)
            val y0 = (crop.top and 0x7FFFFFFE).coerceAtLeast(0)
            val (outW, outH) = fitOutDims(cw, ch)
            val chromaW = cw / 2
            val chromaH = ch / 2
            val totalBytes = 32 + cw * ch + chromaW * chromaH * 2
            val out = ByteArray(totalBytes)
            writeHeader(out, cw, ch, outW, outH, bt709, ptsMs)

            val yPlane = img.planes[0]
            val uPlane = img.planes[1]
            val vPlane = img.planes[2]

            val yBuf = yPlane.buffer.duplicate()
            val uBuf = uPlane.buffer.duplicate()
            val vBuf = vPlane.buffer.duplicate()

            var dst = 32
            dst = copyPlaneSlice(
                yBuf, 0, yPlane.rowStride, yPlane.pixelStride,
                x0, y0, cw, ch, out, dst
            )
            dst = copyPlaneSlice(
                uBuf, 0, uPlane.rowStride, uPlane.pixelStride,
                x0 / 2, y0 / 2, chromaW, chromaH, out, dst
            )
            copyPlaneSlice(
                vBuf, 0, vPlane.rowStride, vPlane.pixelStride,
                x0 / 2, y0 / 2, chromaW, chromaH, out, dst
            )
            return out
        }

        @Suppress("DEPRECATION")
        private fun bufferToI420Packet(
            buf: ByteBuffer,
            fmt: MediaFormat,
            bt709: Boolean,
            ptsMs: Long
        ): ByteArray? {
            val fullW = if (fmt.containsKey(MediaFormat.KEY_WIDTH)) fmt.getInteger(MediaFormat.KEY_WIDTH) else return null
            val fullH = if (fmt.containsKey(MediaFormat.KEY_HEIGHT)) fmt.getInteger(MediaFormat.KEY_HEIGHT) else return null
            val stride = if (fmt.containsKey(MediaFormat.KEY_STRIDE)) fmt.getInteger(MediaFormat.KEY_STRIDE).coerceAtLeast(fullW) else fullW
            val sliceH = if (fmt.containsKey(MediaFormat.KEY_SLICE_HEIGHT)) fmt.getInteger(MediaFormat.KEY_SLICE_HEIGHT).coerceAtLeast(fullH) else fullH
            val cropLeft = if (fmt.containsKey("crop-left")) fmt.getInteger("crop-left") else 0
            val cropTop = if (fmt.containsKey("crop-top")) fmt.getInteger("crop-top") else 0
            val cropRight = if (fmt.containsKey("crop-right")) fmt.getInteger("crop-right") else fullW - 1
            val cropBottom = if (fmt.containsKey("crop-bottom")) fmt.getInteger("crop-bottom") else fullH - 1
            val cw = (((cropRight - cropLeft + 1) and 0x7FFFFFFE)).coerceIn(2, fullW)
            val ch = (((cropBottom - cropTop + 1) and 0x7FFFFFFE)).coerceIn(2, fullH)
            val x0 = (cropLeft and 0x7FFFFFFE).coerceAtLeast(0)
            val y0 = (cropTop and 0x7FFFFFFE).coerceAtLeast(0)
            val (outW, outH) = fitOutDims(cw, ch)
            val chromaW = cw / 2
            val chromaH = ch / 2
            val out = ByteArray(32 + cw * ch + chromaW * chromaH * 2)
            writeHeader(out, cw, ch, outW, outH, bt709, ptsMs)

            val dup = buf.duplicate()
            val yEnd = stride * sliceH
            val colorFmt = if (fmt.containsKey(MediaFormat.KEY_COLOR_FORMAT)) fmt.getInteger(MediaFormat.KEY_COLOR_FORMAT) else 0
            val planar = colorFmt == MediaCodecInfo.CodecCapabilities.COLOR_FormatYUV420Planar
            var dst = 32
            dst = copyPlaneSlice(dup, 0, stride, 1, x0, y0, cw, ch, out, dst)
            if (planar) {
                val cStride = (stride + 1) / 2
                val uPlaneSize = cStride * ((sliceH + 1) / 2)
                dst = copyPlaneSlice(dup, yEnd, cStride, 1, x0 / 2, y0 / 2, chromaW, chromaH, out, dst)
                copyPlaneSlice(dup, yEnd + uPlaneSize, cStride, 1, x0 / 2, y0 / 2, chromaW, chromaH, out, dst)
            } else {
                // NV12 / semi-planar
                dst = copyPlaneSlice(dup, yEnd, stride, 2, x0 / 2, y0 / 2, chromaW, chromaH, out, dst)
                copyPlaneSlice(dup, yEnd + 1, stride, 2, x0 / 2, y0 / 2, chromaW, chromaH, out, dst)
            }
            return out
        }
    }
}
