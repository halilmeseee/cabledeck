package com.halil.cabledeck.ui

import android.annotation.SuppressLint
import android.view.Gravity
import android.view.Surface
import android.view.SurfaceHolder
import android.view.SurfaceView
import android.widget.FrameLayout
import androidx.activity.compose.BackHandler
import androidx.compose.foundation.BorderStroke
import androidx.compose.foundation.Canvas
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.rounded.OpenInNew
import androidx.compose.material.icons.rounded.KeyboardArrowDown
import androidx.compose.material3.DropdownMenu
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.geometry.CornerRadius
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.drawscope.Stroke
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.compose.ui.viewinterop.AndroidView
import com.halil.cabledeck.R
import com.halil.cabledeck.data.AppLanguage
import com.halil.cabledeck.data.CableDeckSettings
import com.halil.cabledeck.data.ResolutionPreset
import com.halil.cabledeck.input.InputManager
import com.halil.cabledeck.protocol.VideoConfig
import com.halil.cabledeck.usb.AccessorySession
import kotlin.math.abs
import kotlin.math.roundToInt

private object DeckColors {
    val Background = Color(0xFF0F172A)
    val CardBg = Color(0xFF162033)
    val SurfaceElevated = Color(0xFF1E293B)
    val Border = Color(0xFF283548)
    val AccentBlue = Color(0xFF2563EB)
    val AccentCyan = Color(0xFF38BDF8)
    val StatusGreen = Color(0xFF22C55E)
    val StatusAmber = Color(0xFFF59E0B)
    val DangerRed = Color(0xFFDC2626)
    val TextPrimary = Color(0xFFF8FAFC)
    val TextSecondary = Color(0xFF94A3B8)
}

enum class MainTab {
    HOME,
    SETTINGS
}

@Composable
fun CableDeckTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = darkColorScheme(
            primary = DeckColors.AccentBlue,
            onPrimary = Color.White,
            secondary = DeckColors.AccentCyan,
            background = DeckColors.Background,
            onBackground = DeckColors.TextPrimary,
            surface = DeckColors.CardBg,
            onSurface = DeckColors.TextPrimary,
            surfaceVariant = DeckColors.SurfaceElevated,
            onSurfaceVariant = DeckColors.TextSecondary,
            outline = DeckColors.Border
        ),
        content = content
    )
}

@Composable
fun CableDeckRoot(
    settings: CableDeckSettings,
    deviceRefreshHz: Int,
    sessionState: AccessorySession.State,
    isSharing: Boolean,
    activeVideoConfig: VideoConfig?,
    linkStats: String?,
    inputManager: InputManager,
    onSurfaceAttached: (Surface) -> Unit,
    onSurfaceDetached: () -> Unit,
    onToggleSharing: () -> Unit,
    onStopSharing: () -> Unit,
    onSelectResolution: (ResolutionPreset) -> Unit,
    onToggleAudio: (Boolean) -> Unit,
    onToggleSPen: (Boolean) -> Unit,
    onToggleTouch: (Boolean) -> Unit,
    onSelectLanguage: (AppLanguage) -> Unit,
    onOpenUrl: (String) -> Unit
) {
    val strings = remember(settings.language) { stringsFor(settings.language) }
    var currentTab by remember { mutableStateOf(MainTab.HOME) }

    if (isSharing) {
        BackHandler(onBack = onStopSharing)
        FullscreenStreamCanvas(
            strings = strings,
            sessionState = sessionState,
            activeVideoConfig = activeVideoConfig,
            linkStats = linkStats,
            inputManager = inputManager,
            onSurfaceAttached = onSurfaceAttached,
            onSurfaceDetached = onSurfaceDetached,
            onStopSharing = onStopSharing
        )
        return
    }

    Column(
        modifier = Modifier
            .fillMaxSize()
            .background(DeckColors.Background)
            .statusBarsPadding()
            .navigationBarsPadding()
    ) {
        CableDeckTopBar(
            strings = strings,
            selectedTab = currentTab,
            onSelectTab = { currentTab = it }
        )

        HorizontalDivider(color = DeckColors.Border, thickness = 1.dp)

        when (currentTab) {
            MainTab.HOME -> HomeTabContent(
                strings = strings,
                settings = settings,
                deviceRefreshHz = deviceRefreshHz,
                sessionState = sessionState,
                isSharing = isSharing,
                onToggleSharing = onToggleSharing
            )

            MainTab.SETTINGS -> SettingsTabContent(
                strings = strings,
                settings = settings,
                onSelectResolution = onSelectResolution,
                onToggleAudio = onToggleAudio,
                onToggleSPen = onToggleSPen,
                onToggleTouch = onToggleTouch,
                onSelectLanguage = onSelectLanguage,
                onOpenUrl = onOpenUrl
            )
        }
    }
}

@Composable
private fun CableDeckTopBar(
    strings: CableDeckStrings,
    selectedTab: MainTab,
    onSelectTab: (MainTab) -> Unit
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .padding(horizontal = 20.dp, vertical = 14.dp),
        verticalAlignment = Alignment.CenterVertically
    ) {
        // Clean CableDeck wordmark image on the left (no second icon beside it)
        Image(
            painter = painterResource(id = R.drawable.cabledeck_wordmark),
            contentDescription = strings.appName,
            contentScale = ContentScale.Fit,
            modifier = Modifier.height(22.dp)
        )

        Spacer(modifier = Modifier.width(22.dp))

        TopBarTabButton(
            label = strings.tabHome,
            selected = selectedTab == MainTab.HOME,
            onClick = { onSelectTab(MainTab.HOME) }
        )

        Spacer(modifier = Modifier.width(8.dp))

        TopBarTabButton(
            label = strings.tabSettings,
            selected = selectedTab == MainTab.SETTINGS,
            onClick = { onSelectTab(MainTab.SETTINGS) }
        )
    }
}

@Composable
private fun TopBarTabButton(
    label: String,
    selected: Boolean,
    onClick: () -> Unit
) {
    val bg = if (selected) DeckColors.SurfaceElevated else Color.Transparent
    val border = if (selected) DeckColors.Border else Color.Transparent
    val textColor = if (selected) DeckColors.TextPrimary else DeckColors.TextSecondary

    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(bg)
            .border(1.dp, border, RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 8.dp),
        contentAlignment = Alignment.Center
    ) {
        Text(
            text = label,
            color = textColor,
            fontSize = 14.sp,
            fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium
        )
    }
}

@Composable
private fun HomeTabContent(
    strings: CableDeckStrings,
    settings: CableDeckSettings,
    deviceRefreshHz: Int,
    sessionState: AccessorySession.State,
    isSharing: Boolean,
    onToggleSharing: () -> Unit
) {
    val isActiveLink = sessionState is AccessorySession.State.Streaming ||
        sessionState is AccessorySession.State.WaitingForKeyframe ||
        sessionState is AccessorySession.State.Handshaking

    val statusText = when (sessionState) {
        is AccessorySession.State.Streaming -> strings.statusPcConnected
        is AccessorySession.State.WaitingForKeyframe -> strings.statusWaitingKeyframe
        is AccessorySession.State.Handshaking -> strings.statusHandshaking
        is AccessorySession.State.AwaitingPermission -> strings.statusAwaitingPermission
        is AccessorySession.State.Error -> "${strings.footerErrorPrefix}${sessionState.message}"
        AccessorySession.State.WaitingForUsb -> strings.statusPcReady
    }

    val statusDotColor = when (sessionState) {
        is AccessorySession.State.Error -> DeckColors.DangerRed
        is AccessorySession.State.AwaitingPermission -> DeckColors.StatusAmber
        else -> DeckColors.StatusGreen
    }

    val footerText = when (sessionState) {
        is AccessorySession.State.Error -> "${strings.footerErrorPrefix}${sessionState.message}"
        is AccessorySession.State.AwaitingPermission -> strings.footerAoaPermissionNeeded
        else -> if (isActiveLink) strings.footerStreamingActive else strings.footerAoaReady
    }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 24.dp, vertical = 24.dp),
        contentAlignment = Alignment.Center
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .widthIn(max = 480.dp),
            horizontalAlignment = Alignment.CenterHorizontally
        ) {
            // Central Status Card
            Surface(
                modifier = Modifier.fillMaxWidth(),
                shape = RoundedCornerShape(12.dp),
                color = DeckColors.CardBg,
                border = BorderStroke(1.dp, DeckColors.Border)
            ) {
                Column(
                    modifier = Modifier
                        .fillMaxWidth()
                        .padding(horizontal = 24.dp, vertical = 30.dp),
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    MinimalBridgeGraphic(
                        modifier = Modifier.size(width = 112.dp, height = 56.dp)
                    )

                    Spacer(modifier = Modifier.height(20.dp))

                    Row(
                        verticalAlignment = Alignment.CenterVertically,
                        horizontalArrangement = Arrangement.Center
                    ) {
                        Box(
                            modifier = Modifier
                                .size(9.dp)
                                .clip(CircleShape)
                                .background(statusDotColor)
                        )
                        Spacer(modifier = Modifier.width(8.dp))
                        Text(
                            text = statusText,
                            color = DeckColors.TextPrimary,
                            fontSize = 16.sp,
                            fontWeight = FontWeight.SemiBold,
                            maxLines = 1,
                            overflow = TextOverflow.Ellipsis
                        )
                    }

                    Spacer(modifier = Modifier.height(16.dp))

                    // Two Pill Badges: dynamic device refresh rate and selected resolution
                    Row(
                        horizontalArrangement = Arrangement.spacedBy(10.dp),
                        verticalAlignment = Alignment.CenterVertically
                    ) {
                        StatusPillBadge(text = "$deviceRefreshHz Hz")
                        StatusPillBadge(text = settings.resolution.label)
                    }
                }
            }

            Spacer(modifier = Modifier.height(16.dp))

            // Full-width Primary Blue (#2563EB) Start / Stop Sharing Button
            Box(
                modifier = Modifier
                    .fillMaxWidth()
                    .height(50.dp)
                    .clip(RoundedCornerShape(10.dp))
                    .background(if (isSharing) DeckColors.DangerRed else DeckColors.AccentBlue)
                    .clickable(onClick = onToggleSharing),
                contentAlignment = Alignment.Center
            ) {
                Text(
                    text = if (isSharing) strings.btnStopSharing else strings.btnStartSharing,
                    color = Color.White,
                    fontSize = 15.sp,
                    fontWeight = FontWeight.SemiBold
                )
            }

            Spacer(modifier = Modifier.height(12.dp))

            Text(
                text = footerText,
                color = DeckColors.TextSecondary,
                fontSize = 13.sp,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
                textAlign = TextAlign.Center
            )
        }
    }
}

@Composable
private fun MinimalBridgeGraphic(modifier: Modifier = Modifier) {
    Canvas(modifier = modifier) {
        val strokePx = 2.4.dp.toPx()
        val stroke = Stroke(width = strokePx, cap = StrokeCap.Round)
        val slate = Color(0xFFE2E8F0)
        val w = size.width
        val h = size.height

        // Left: minimal monitor frame
        val monLeft = w * 0.04f
        val monTop = h * 0.16f
        val monW = w * 0.42f
        val monH = h * 0.56f
        drawRoundRect(
            color = slate,
            topLeft = Offset(monLeft, monTop),
            size = Size(monW, monH),
            cornerRadius = CornerRadius(4.dp.toPx(), 4.dp.toPx()),
            style = stroke
        )
        val monCenterX = monLeft + monW / 2f
        val monBottom = monTop + monH
        drawLine(
            color = slate,
            start = Offset(monCenterX, monBottom),
            end = Offset(monCenterX, h * 0.86f),
            strokeWidth = strokePx,
            cap = StrokeCap.Round
        )
        drawLine(
            color = slate,
            start = Offset(monCenterX - w * 0.09f, h * 0.86f),
            end = Offset(monCenterX + w * 0.09f, h * 0.86f),
            strokeWidth = strokePx,
            cap = StrokeCap.Round
        )

        // Right: upright minimal device frame
        val devLeft = w * 0.72f
        val devTop = h * 0.10f
        val devW = w * 0.24f
        val devH = h * 0.78f
        drawRoundRect(
            color = slate,
            topLeft = Offset(devLeft, devTop),
            size = Size(devW, devH),
            cornerRadius = CornerRadius(4.dp.toPx(), 4.dp.toPx()),
            style = stroke
        )

        // Straight cyan-blue line-dot bridge
        val bridgeY = h * 0.46f
        val bridgeStartX = monLeft + monW
        val bridgeEndX = devLeft
        drawLine(
            color = DeckColors.AccentBlue,
            start = Offset(bridgeStartX, bridgeY),
            end = Offset(bridgeEndX, bridgeY),
            strokeWidth = strokePx,
            cap = StrokeCap.Round
        )
        val dotR = 3.2.dp.toPx()
        val span = bridgeEndX - bridgeStartX
        drawCircle(
            color = DeckColors.AccentCyan,
            radius = dotR,
            center = Offset(bridgeStartX + span * 0.25f, bridgeY)
        )
        drawCircle(
            color = DeckColors.AccentCyan,
            radius = dotR * 1.1f,
            center = Offset(bridgeStartX + span * 0.50f, bridgeY)
        )
        drawCircle(
            color = DeckColors.AccentBlue,
            radius = dotR,
            center = Offset(bridgeStartX + span * 0.75f, bridgeY)
        )
    }
}

@Composable
private fun StatusPillBadge(text: String) {
    Box(
        modifier = Modifier
            .clip(RoundedCornerShape(8.dp))
            .background(DeckColors.SurfaceElevated)
            .border(1.dp, DeckColors.Border, RoundedCornerShape(8.dp))
            .padding(horizontal = 12.dp, vertical = 6.dp),
        contentAlignment = Alignment.Center
    ) {
        Text(
            text = text,
            color = DeckColors.TextPrimary,
            fontSize = 13.sp,
            fontWeight = FontWeight.Medium
        )
    }
}

@Composable
private fun SettingsTabContent(
    strings: CableDeckStrings,
    settings: CableDeckSettings,
    onSelectResolution: (ResolutionPreset) -> Unit,
    onToggleAudio: (Boolean) -> Unit,
    onToggleSPen: (Boolean) -> Unit,
    onToggleTouch: (Boolean) -> Unit,
    onSelectLanguage: (AppLanguage) -> Unit,
    onOpenUrl: (String) -> Unit
) {
    var showResolutionMenu by remember { mutableStateOf(false) }

    Box(
        modifier = Modifier
            .fillMaxSize()
            .verticalScroll(rememberScrollState())
            .padding(horizontal = 24.dp, vertical = 20.dp),
        contentAlignment = Alignment.TopCenter
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .widthIn(max = 560.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp)
        ) {
            // Card 1: Yayın & Giriş (Resolution, Audio, S-Pen, Touch — no Extend Display row)
            SettingsCard(title = strings.cardStreamInputTitle) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically
                ) {
                    Text(
                        text = strings.settingResolution,
                        color = DeckColors.TextPrimary,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier
                            .weight(1f)
                            .padding(end = 12.dp)
                    )

                    Box(
                        modifier = Modifier.wrapContentSize(Alignment.TopEnd)
                    ) {
                        Row(
                            modifier = Modifier
                                .heightIn(min = 40.dp)
                                .clip(RoundedCornerShape(8.dp))
                                .background(DeckColors.SurfaceElevated)
                                .border(1.dp, DeckColors.Border, RoundedCornerShape(8.dp))
                                .clickable { showResolutionMenu = true }
                                .padding(horizontal = 12.dp, vertical = 8.dp),
                            verticalAlignment = Alignment.CenterVertically
                        ) {
                            Text(
                                text = settings.resolution.label,
                                color = DeckColors.TextPrimary,
                                fontSize = 14.sp,
                                fontWeight = FontWeight.Medium,
                                maxLines = 1,
                                softWrap = false
                            )
                            Spacer(modifier = Modifier.width(6.dp))
                            Icon(
                                imageVector = Icons.Rounded.KeyboardArrowDown,
                                contentDescription = null,
                                tint = DeckColors.TextSecondary,
                                modifier = Modifier.size(18.dp)
                            )
                        }

                        DropdownMenu(
                            expanded = showResolutionMenu,
                            onDismissRequest = { showResolutionMenu = false },
                            modifier = Modifier
                                .widthIn(min = 172.dp)
                                .background(DeckColors.SurfaceElevated)
                        ) {
                            ResolutionPreset.entries.forEach { preset ->
                                DropdownMenuItem(
                                    text = {
                                        Text(
                                            text = preset.label,
                                            color = if (preset == settings.resolution) {
                                                DeckColors.AccentCyan
                                            } else {
                                                DeckColors.TextPrimary
                                            },
                                            fontWeight = if (preset == settings.resolution) {
                                                FontWeight.SemiBold
                                            } else {
                                                FontWeight.Normal
                                            },
                                            maxLines = 1
                                        )
                                    },
                                    onClick = {
                                        onSelectResolution(preset)
                                        showResolutionMenu = false
                                    }
                                )
                            }
                        }
                    }
                }

                HorizontalDivider(
                    modifier = Modifier.padding(vertical = 12.dp),
                    color = DeckColors.Border
                )

                SettingsToggleRow(
                    title = strings.settingAudioTitle,
                    subtitle = strings.settingAudioSubtitle,
                    checked = settings.audioEnabled,
                    onCheckedChange = onToggleAudio
                )

                HorizontalDivider(
                    modifier = Modifier.padding(vertical = 12.dp),
                    color = DeckColors.Border
                )

                SettingsToggleRow(
                    title = strings.settingSPenTitle,
                    subtitle = strings.settingSPenSubtitle,
                    checked = settings.sPenEnabled,
                    onCheckedChange = onToggleSPen
                )

                HorizontalDivider(
                    modifier = Modifier.padding(vertical = 12.dp),
                    color = DeckColors.Border
                )

                SettingsToggleRow(
                    title = strings.settingTouchTitle,
                    subtitle = strings.settingTouchSubtitle,
                    checked = settings.touchEnabled,
                    onCheckedChange = onToggleTouch
                )
            }

            // Card 2: Uygulama & Kaynaklar
            SettingsCard(title = strings.cardAppResourcesTitle) {
                Row(
                    modifier = Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.SpaceBetween
                ) {
                    Text(
                        text = strings.settingLanguageTitle,
                        color = DeckColors.TextPrimary,
                        fontSize = 15.sp,
                        fontWeight = FontWeight.Medium
                    )

                    Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                        AppLanguage.entries.forEach { lang ->
                            val selected = settings.language == lang
                            Box(
                                modifier = Modifier
                                    .clip(RoundedCornerShape(8.dp))
                                    .background(if (selected) DeckColors.AccentBlue else DeckColors.SurfaceElevated)
                                    .border(
                                        1.dp,
                                        if (selected) DeckColors.AccentBlue else DeckColors.Border,
                                        RoundedCornerShape(8.dp)
                                    )
                                    .clickable { onSelectLanguage(lang) }
                                    .padding(horizontal = 14.dp, vertical = 8.dp),
                                contentAlignment = Alignment.Center
                            ) {
                                Text(
                                    text = lang.displayName,
                                    color = if (selected) Color.White else DeckColors.TextSecondary,
                                    fontSize = 13.sp,
                                    fontWeight = if (selected) FontWeight.SemiBold else FontWeight.Medium
                                )
                            }
                        }
                    }
                }

                HorizontalDivider(
                    modifier = Modifier.padding(vertical = 12.dp),
                    color = DeckColors.Border
                )

                SettingsLinkButtonRow(
                    label = strings.btnGithubRepo,
                    onClick = { onOpenUrl(GITHUB_REPO_URL) }
                )

                Spacer(modifier = Modifier.height(10.dp))

                SettingsLinkButtonRow(
                    label = strings.btnReportIssue,
                    onClick = { onOpenUrl(GITHUB_ISSUES_URL) }
                )
            }

            // Card 3: Hakkında
            SettingsCard(title = strings.cardAboutTitle) {
                Text(
                    text = strings.aboutSignature,
                    color = DeckColors.TextSecondary,
                    fontSize = 14.sp,
                    fontWeight = FontWeight.Medium
                )
            }
        }
    }
}

@Composable
private fun SettingsCard(
    title: String,
    content: @Composable () -> Unit
) {
    Surface(
        modifier = Modifier.fillMaxWidth(),
        shape = RoundedCornerShape(12.dp),
        color = DeckColors.CardBg,
        border = BorderStroke(1.dp, DeckColors.Border)
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(18.dp)
        ) {
            Text(
                text = title,
                color = DeckColors.TextSecondary,
                fontSize = 12.sp,
                fontWeight = FontWeight.SemiBold,
                letterSpacing = 0.5.sp
            )
            Spacer(modifier = Modifier.height(14.dp))
            content()
        }
    }
}

@Composable
private fun SettingsToggleRow(
    title: String,
    subtitle: String,
    checked: Boolean,
    onCheckedChange: (Boolean) -> Unit
) {
    Row(
        modifier = Modifier.fillMaxWidth(),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween
    ) {
        Column(
            modifier = Modifier
                .weight(1f)
                .padding(end = 16.dp)
        ) {
            Text(
                text = title,
                color = DeckColors.TextPrimary,
                fontSize = 15.sp,
                fontWeight = FontWeight.Medium
            )
            Spacer(modifier = Modifier.height(2.dp))
            Text(
                text = subtitle,
                color = DeckColors.TextSecondary,
                fontSize = 13.sp
            )
        }

        Switch(
            checked = checked,
            onCheckedChange = onCheckedChange,
            colors = SwitchDefaults.colors(
                checkedThumbColor = Color.White,
                checkedTrackColor = DeckColors.AccentBlue,
                uncheckedThumbColor = DeckColors.TextSecondary,
                uncheckedTrackColor = DeckColors.SurfaceElevated,
                uncheckedBorderColor = DeckColors.Border
            )
        )
    }
}

@Composable
private fun SettingsLinkButtonRow(
    label: String,
    onClick: () -> Unit
) {
    Row(
        modifier = Modifier
            .fillMaxWidth()
            .clip(RoundedCornerShape(8.dp))
            .background(DeckColors.SurfaceElevated.copy(alpha = 0.7f))
            .border(1.dp, DeckColors.Border, RoundedCornerShape(8.dp))
            .clickable(onClick = onClick)
            .padding(horizontal = 14.dp, vertical = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.SpaceBetween
    ) {
        Text(
            text = label,
            color = DeckColors.TextPrimary,
            fontSize = 14.sp,
            fontWeight = FontWeight.Medium
        )
        Icon(
            imageVector = Icons.AutoMirrored.Rounded.OpenInNew,
            contentDescription = null,
            tint = DeckColors.TextSecondary,
            modifier = Modifier.size(17.dp)
        )
    }
}

@SuppressLint("ClickableViewAccessibility")
@Composable
private fun FullscreenStreamCanvas(
    strings: CableDeckStrings,
    sessionState: AccessorySession.State,
    activeVideoConfig: VideoConfig?,
    linkStats: String?,
    inputManager: InputManager,
    onSurfaceAttached: (Surface) -> Unit,
    onSurfaceDetached: () -> Unit,
    onStopSharing: () -> Unit
) {
    Box(
        modifier = Modifier
            .fillMaxSize()
            .background(Color.Black),
        contentAlignment = Alignment.Center
    ) {
        AndroidView(
            modifier = Modifier.fillMaxSize(),
            factory = { ctx ->
                val container = FrameLayout(ctx).apply {
                    setBackgroundColor(android.graphics.Color.BLACK)
                }
                val sv = SurfaceView(ctx).apply {
                    isClickable = true
                    isFocusable = true
                    isFocusableInTouchMode = true
                    layoutParams = FrameLayout.LayoutParams(
                        FrameLayout.LayoutParams.MATCH_PARENT,
                        FrameLayout.LayoutParams.MATCH_PARENT,
                        Gravity.CENTER
                    )
                    holder.addCallback(object : SurfaceHolder.Callback {
                        override fun surfaceCreated(holder: SurfaceHolder) {
                            onSurfaceAttached(holder.surface)
                        }

                        override fun surfaceChanged(holder: SurfaceHolder, format: Int, w: Int, h: Int) {
                            onSurfaceAttached(holder.surface)
                        }

                        override fun surfaceDestroyed(holder: SurfaceHolder) {
                            onSurfaceDetached()
                        }
                    })
                    setOnTouchListener { view, event -> inputManager.onTouchEvent(view, event) }
                    setOnHoverListener { view, event -> inputManager.onHoverEvent(view, event) }
                    setOnGenericMotionListener { view, event -> inputManager.onGenericMotionEvent(view, event) }
                }
                container.addView(sv)
                container.tag = sv
                container
            },
            update = { container ->
                val sv = container.tag as? SurfaceView ?: return@AndroidView
                applyAspectFit(container, sv, activeVideoConfig)
            }
        )

        if (sessionState !is AccessorySession.State.Streaming) {
            Surface(
                shape = RoundedCornerShape(12.dp),
                color = DeckColors.CardBg.copy(alpha = 0.94f),
                border = BorderStroke(1.dp, DeckColors.Border)
            ) {
                Column(
                    modifier = Modifier.padding(horizontal = 28.dp, vertical = 22.dp),
                    horizontalAlignment = Alignment.CenterHorizontally
                ) {
                    val title = when (sessionState) {
                        is AccessorySession.State.AwaitingPermission -> strings.statusAwaitingPermission
                        is AccessorySession.State.Handshaking -> strings.statusHandshaking
                        is AccessorySession.State.WaitingForKeyframe -> strings.statusWaitingKeyframe
                        is AccessorySession.State.Error -> "${strings.footerErrorPrefix}${sessionState.message}"
                        AccessorySession.State.WaitingForUsb -> strings.canvasWaitingTitle
                        is AccessorySession.State.Streaming -> ""
                    }
                    Text(
                        text = title,
                        color = DeckColors.TextPrimary,
                        fontSize = 16.sp,
                        fontWeight = FontWeight.SemiBold
                    )
                    Spacer(modifier = Modifier.height(6.dp))
                    Text(
                        text = linkStats ?: strings.canvasWaitingSubtitle,
                        color = DeckColors.TextSecondary,
                        fontSize = 13.sp
                    )
                    Spacer(modifier = Modifier.height(16.dp))
                    Box(
                        modifier = Modifier
                            .clip(RoundedCornerShape(8.dp))
                            .background(DeckColors.SurfaceElevated)
                            .border(1.dp, DeckColors.Border, RoundedCornerShape(8.dp))
                            .clickable(onClick = onStopSharing)
                            .padding(horizontal = 18.dp, vertical = 9.dp),
                        contentAlignment = Alignment.Center
                    ) {
                        Text(
                            text = strings.btnStopSharing,
                            color = DeckColors.TextPrimary,
                            fontSize = 13.sp,
                            fontWeight = FontWeight.Medium
                        )
                    }
                }
            }
        }
    }
}

private fun applyAspectFit(container: FrameLayout, sv: SurfaceView, config: VideoConfig?) {
    val lp = sv.layoutParams as FrameLayout.LayoutParams
    if (config == null || config.width <= 0 || config.height <= 0 ||
        container.width <= 0 || container.height <= 0
    ) {
        if (lp.width != FrameLayout.LayoutParams.MATCH_PARENT ||
            lp.height != FrameLayout.LayoutParams.MATCH_PARENT
        ) {
            lp.width = FrameLayout.LayoutParams.MATCH_PARENT
            lp.height = FrameLayout.LayoutParams.MATCH_PARENT
            lp.gravity = Gravity.CENTER
            sv.layoutParams = lp
        }
        return
    }
    val videoAspect = config.width.toDouble() / config.height.toDouble()
    val containerAspect = container.width.toDouble() / container.height.toDouble()
    val targetW: Int
    val targetH: Int
    if (abs(videoAspect - containerAspect) < 0.005) {
        targetW = FrameLayout.LayoutParams.MATCH_PARENT
        targetH = FrameLayout.LayoutParams.MATCH_PARENT
    } else if (videoAspect > containerAspect) {
        targetW = container.width
        targetH = (container.width / videoAspect).roundToInt().coerceAtLeast(1)
    } else {
        targetW = (container.height * videoAspect).roundToInt().coerceAtLeast(1)
        targetH = container.height
    }
    if (lp.width != targetW || lp.height != targetH || lp.gravity != Gravity.CENTER) {
        lp.width = targetW
        lp.height = targetH
        lp.gravity = Gravity.CENTER
        sv.layoutParams = lp
    }
}

private const val GITHUB_REPO_URL = "https://github.com/halilmeseee/cabledeck"
private const val GITHUB_ISSUES_URL = "https://github.com/halilmeseee/cabledeck/issues"
