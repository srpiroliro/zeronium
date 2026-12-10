package sh.zeronium.android.ui

import androidx.compose.foundation.Canvas
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.ExperimentalMaterial3ExpressiveApi
import androidx.compose.material3.Icon
import androidx.compose.material3.LoadingIndicator
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import sh.zeronium.android.design.LocalDarkTheme
import sh.zeronium.android.design.ProjectColors
import uniffi.zeronium_core.ChatIndicator
import uniffi.zeronium_core.SessionRow
import uniffi.zeronium_core.TruchetTile
import uniffi.zeronium_core.projectColorIndex

fun segmentShape(index: Int, count: Int, outer: Dp = 24.dp, inner: Dp = 6.dp): Shape {
    val top = if (index == 0) outer else inner
    val bottom = if (index == count - 1) outer else inner
    return RoundedCornerShape(topStart = top, topEnd = top, bottomStart = bottom, bottomEnd = bottom)
}

@Composable
fun SectionHeader(text: String, modifier: Modifier = Modifier, trailing: @Composable (() -> Unit)? = null) {
    Box(modifier.fillMaxWidth().padding(start = 20.dp, end = 12.dp, top = 20.dp, bottom = 8.dp)) {
        Text(
            text,
            style = MaterialTheme.typography.labelLarge,
            color = MaterialTheme.colorScheme.primary,
            modifier = Modifier.align(Alignment.CenterStart),
        )
        trailing?.let { Box(Modifier.align(Alignment.CenterEnd)) { it() } }
    }
}

@Composable
fun SegmentedGroup(
    count: Int,
    modifier: Modifier = Modifier,
    item: @Composable (index: Int, shape: Shape) -> Unit,
) {
    Column(modifier.padding(horizontal = 12.dp)) {
        for (i in 0 until count) {
            item(i, segmentShape(i, count))
            if (i < count - 1) Spacer(Modifier.height(2.dp))
        }
    }
}

@Composable
fun ProjectTile(tile: TruchetTile?, size: Dp = 40.dp, modifier: Modifier = Modifier) {
    if (tile == null) {
        val tone = ProjectColors.color(0, LocalDarkTheme.current)
        Box(
            modifier.size(size).clip(CircleShape).background(tone.copy(alpha = 0.16f)),
            contentAlignment = Alignment.Center,
        ) {
            sh.zeronium.android.design.ZIcon(sh.zeronium.android.design.ZIcons.Home, null, Modifier.size(size * 0.5f), tint = tone)
        }
        return
    }
    val mask = tile.mask.toInt()
    val bg = Color(tile.bg.toLong() or 0xFF000000L)
    val primary = Color(tile.primary.toLong() or 0xFF000000L)
    val secondary = Color(tile.secondary.toLong() or 0xFF000000L)
    Canvas(modifier.size(size).clip(RoundedCornerShape(size * 0.26f))) {
        drawRect(bg)
        val cell = this.size.minDimension / 3f
        val r = cell / 2f
        val stroke = Stroke(width = cell * 0.28f, cap = StrokeCap.Butt)
        val arcSize = Size(cell, cell)
        for (cy in 0 until 3) {
            for (cx in 0 until 3) {
                val idx = cy * 3 + cx
                val flip = ((mask ushr idx) and 1) != 0
                val left = cx * cell
                val top = cy * cell
                val right = left + cell
                val bottom = top + cell
                val color = if (((cx + cy) and 1) == 0) primary else secondary
                if (flip) {
                    drawArc(color, startAngle = 90f, sweepAngle = 90f, useCenter = false, topLeft = Offset(right - r, top - r), size = arcSize, style = stroke)
                    drawArc(color, startAngle = 270f, sweepAngle = 90f, useCenter = false, topLeft = Offset(left - r, bottom - r), size = arcSize, style = stroke)
                } else {
                    drawArc(color, startAngle = 0f, sweepAngle = 90f, useCenter = false, topLeft = Offset(left - r, top - r), size = arcSize, style = stroke)
                    drawArc(color, startAngle = 180f, sweepAngle = 90f, useCenter = false, topLeft = Offset(right - r, bottom - r), size = arcSize, style = stroke)
                }
            }
        }
    }
}

fun SessionRow.colorIndex(): Int = (project?.colorIndex ?: projectColorIndex("home")).toInt()

@Composable
fun successColor(): Color = if (LocalDarkTheme.current) Color(0xFF34D399) else Color(0xFF15803D)

@Composable
fun warningColor(): Color = if (LocalDarkTheme.current) Color(0xFFFACC15) else Color(0xFFA16207)

@OptIn(ExperimentalMaterial3ExpressiveApi::class)
@Composable
fun StatusLabel(row: SessionRow) {
    @Composable
    fun label(text: String, color: Color, dot: Boolean) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            if (dot) {
                Box(Modifier.size(7.dp).clip(CircleShape).background(color))
            } else {
                sh.zeronium.android.design.ZIcon(sh.zeronium.android.design.ZIcons.Check, null, Modifier.size(15.dp), tint = color)
            }
            Spacer(Modifier.width(5.dp))
            Text(text, style = MaterialTheme.typography.labelLarge, color = color)
        }
    }
    if (row.sendState == uniffi.zeronium_core.SendState.FAILED) return label("Failed", MaterialTheme.colorScheme.error, dot = true)
    when (row.indicator) {
        ChatIndicator.WORKING, ChatIndicator.WAITING -> LoadingIndicator(Modifier.size(26.dp))
        ChatIndicator.AWAITING_INPUT -> label("Input", MaterialTheme.colorScheme.primary, dot = true)
        ChatIndicator.ERRORED -> label("Failed", MaterialTheme.colorScheme.error, dot = true)
        ChatIndicator.COMPLETED, ChatIndicator.IDLE -> if (row.indicator == ChatIndicator.COMPLETED && row.unseen) label("Done", successColor(), dot = false) else Row(verticalAlignment = Alignment.CenterVertically) {
            if (row.unseen) {
                Box(Modifier.size(7.dp).clip(CircleShape).background(MaterialTheme.colorScheme.primary))
                Spacer(Modifier.width(5.dp))
            }
            Text(row.timeLabel, style = MaterialTheme.typography.labelLarge, color = MaterialTheme.colorScheme.outline)
        }
    }
}

@Composable
fun composerContainer(): Color =
    if (LocalDarkTheme.current) MaterialTheme.colorScheme.surfaceContainerHigh else MaterialTheme.colorScheme.surfaceContainerLowest

@Composable
fun chipContainer(): Color =
    if (LocalDarkTheme.current) MaterialTheme.colorScheme.surfaceContainerHighest else MaterialTheme.colorScheme.surfaceContainer

@Composable
fun segmentedShapes(index: Int, count: Int): androidx.compose.material3.ListItemShapes =
    if (count == 1) {
        androidx.compose.material3.ListItemDefaults.shapes(shape = RoundedCornerShape(24.dp))
    } else {
        androidx.compose.material3.ListItemDefaults.segmentedShapes(index, count)
    }

@Composable
fun DialogSystemBars(lightIcons: Boolean = LocalDarkTheme.current) {
    val view = androidx.compose.ui.platform.LocalView.current
    androidx.compose.runtime.SideEffect {
        val window = (view.parent as? androidx.compose.ui.window.DialogWindowProvider)?.window ?: return@SideEffect
        androidx.core.view.WindowCompat.getInsetsController(window, view).apply {
            isAppearanceLightStatusBars = !lightIcons
            isAppearanceLightNavigationBars = !lightIcons
        }
    }
}
