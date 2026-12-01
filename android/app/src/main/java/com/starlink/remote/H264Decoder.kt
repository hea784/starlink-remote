package com.starlink.remote

import android.media.MediaCodec
import android.media.MediaFormat
import android.os.Build
import android.util.Log
import android.view.Surface
import java.nio.ByteBuffer
import java.util.concurrent.LinkedBlockingQueue
import java.util.concurrent.TimeUnit

/**
 * MediaCodec H.264 硬解：Annex B AU -> Surface（TextureView）。
 * 队列满时丢旧帧，保证低延迟；等待首个包含 SPS/PPS 的 AU 后再 configure。
 */
class H264Decoder(
    private val onFrame: () -> Unit,
    private val onSize: (Int, Int) -> Unit,
    private val onActive: () -> Unit,
) {
    private val lock = Any()
    private var codec: MediaCodec? = null
    private var surface: Surface? = null
    private var thread: Thread? = null

    @Volatile
    private var running = false
    private val queue = LinkedBlockingQueue<ByteArray>(24)
    private var ptsUs = 0L
    private var csd0: ByteArray? = null
    private var csd1: ByteArray? = null
    private var configured = false

    fun attach(surface: Surface) {
        synchronized(lock) {
            Log.i("SL", "decoder attach, codec=${codec != null} csd=${csd0?.size}/${csd1?.size}")
            if (this.surface === surface && codec != null) return
            releaseLocked()
            this.surface = surface
            queue.clear()
            maybeStartLocked()
        }
    }

    fun detach() {
        synchronized(lock) {
            releaseLocked()
            surface = null
        }
    }

    fun reset() {
        synchronized(lock) {
            releaseLocked()
            csd0 = null
            csd1 = null
        }
    }

    fun feed(au: ByteArray) {
        synchronized(lock) {
            collectCsd(au)
            if (!configured) maybeStartLocked()
            if (!configured) {
                if (queue.size < 12) queue.offer(au)
                return
            }
            if (queue.size >= 6) queue.poll()
            queue.offer(au)
        }
    }

    private fun collectCsd(au: ByteArray) {
        var i = 0
        while (i + 3 < au.size) {
            if (au[i] == 0.toByte() && au[i + 1] == 0.toByte() && au[i + 2] == 1.toByte()) {
                val start = i
                val type = au[i + 3].toInt() and 0x1f
                val next = findStart(au, i + 4)
                val end = if (next < 0) au.size else next
                if (type == 7 && csd0 == null) csd0 = au.copyOfRange(start + 4, end)
                if (type == 8 && csd1 == null) csd1 = au.copyOfRange(start + 4, end)
                i = if (next < 0) au.size else next
            } else {
                i++
            }
        }
    }

    private fun findStart(b: ByteArray, from: Int): Int {
        var i = from
        while (i + 2 < b.size) {
            if (b[i] == 0.toByte() && b[i + 1] == 0.toByte() && b[i + 2] == 1.toByte()) return i
            i++
        }
        return -1
    }

    private fun maybeStartLocked() {
        val s = surface ?: return
        val sps = csd0 ?: return
        val pps = csd1 ?: return
        if (codec != null) return
        try {
            val fmt = MediaFormat.createVideoFormat(MediaFormat.MIMETYPE_VIDEO_AVC, 1920, 1080)
            fmt.setInteger(MediaFormat.KEY_MAX_INPUT_SIZE, 4 * 1024 * 1024)
            fmt.setByteBuffer("csd-0", ByteBuffer.wrap(sps))
            fmt.setByteBuffer("csd-1", ByteBuffer.wrap(pps))
            if (Build.VERSION.SDK_INT >= 30) fmt.setInteger(MediaFormat.KEY_LOW_LATENCY, 1)
            fmt.setInteger(MediaFormat.KEY_PRIORITY, 0)
            try {
                fmt.setInteger(MediaFormat.KEY_OPERATING_RATE, 144)
            } catch (_: Exception) {}
            val c = MediaCodec.createDecoderByType(MediaFormat.MIMETYPE_VIDEO_AVC)
            c.configure(fmt, s, null, 0)
            c.start()
            codec = c
            configured = true
            running = true
            thread = Thread({ decodeLoop(c) }, "h264-decode").apply {
                isDaemon = true
                start()
            }
            Log.i("SL", "MediaCodec started csd=${sps.size}/${pps.size}")
        } catch (e: Exception) {
            Log.e("SL", "MediaCodec init failed", e)
            codec = null
            configured = false
        }
    }

    private fun decodeLoop(c: MediaCodec) {
        val info = MediaCodec.BufferInfo()
        while (running && codec === c) {
            val au = try {
                queue.poll(100, TimeUnit.MILLISECONDS)
            } catch (_: InterruptedException) {
                null
            }
            if (au != null) {
                try {
                    val inIdx = c.dequeueInputBuffer(5000)
                    if (inIdx >= 0) {
                        val ib = c.getInputBuffer(inIdx)
                        if (ib != null) {
                            ib.clear()
                            ib.put(au)
                            c.queueInputBuffer(inIdx, 0, au.size, ptsUs, 0)
                            ptsUs += 6944
                        }
                    }
                } catch (e: Exception) {
                    Log.w("SL", "decode feed: ${e.message}")
                }
            }
            while (true) {
                val outIdx = try {
                    c.dequeueOutputBuffer(info, 0)
                } catch (_: Exception) {
                    -1
                }
                if (outIdx >= 0) {
                    c.releaseOutputBuffer(outIdx, true)
                    onActive()
                    onFrame()
                } else if (outIdx == MediaCodec.INFO_OUTPUT_FORMAT_CHANGED) {
                    try {
                        val f = c.outputFormat
                        onSize(f.getInteger(MediaFormat.KEY_WIDTH), f.getInteger(MediaFormat.KEY_HEIGHT))
                    } catch (_: Exception) {}
                    break
                } else {
                    break
                }
            }
        }
    }

    private fun releaseLocked() {
        running = false
        thread?.let { t ->
            try {
                t.join(300)
            } catch (_: InterruptedException) {}
        }
        thread = null
        try {
            codec?.stop()
        } catch (_: Exception) {}
        try {
            codec?.release()
        } catch (_: Exception) {}
        codec = null
        configured = false
        queue.clear()
    }
}
