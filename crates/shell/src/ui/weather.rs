use std::rc::Rc;

use bkss_core::{RuntimeHandle, ShellError};
use bkss_ui::effects::{GlassState, MountedGlassDecoration};
use gpui::{
    App, AppContext, Context, DisplayId, Div, Entity, FontWeight, IntoElement, Render, Window, div,
    prelude::*, px, rgb,
};

use crate::sources::{WeatherCondition, WeatherDetails, WeatherState, WeatherStatus};

use super::{
    desktop::{Desktop, Panel, PanelLifetime},
    icons::{self, Icon},
    live::Live,
    shared::{button, label, muted, row},
    theme::{self, DATA_FONT, SECONDARY},
};

pub(super) const WEATHER_WIDTH: f32 = 260.;

pub(super) struct WeatherView {
    desktop: Rc<Desktop>,
    display: DisplayId,
    glass: MountedGlassDecoration,
    weather: Live<WeatherState>,
    _lifetime: PanelLifetime,
}

impl WeatherView {
    pub(super) fn mount(
        desktop: Rc<Desktop>,
        display: DisplayId,
        runtime: &RuntimeHandle,
        cx: &mut App,
    ) -> Result<Entity<Self>, ShellError> {
        let weather = runtime.mount(&desktop.services.weather, cx)?;
        Ok(cx.new(|cx| Self {
            display,
            glass: MountedGlassDecoration::new(desktop.calendar_style.clone(), cx),
            weather: Live::new(weather, cx),
            _lifetime: desktop.lifetime(Panel::Weather, display),
            desktop,
        }))
    }
}

impl Render for WeatherView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let display = self.display;
        let close = self.desktop.clone();
        let weather = self.weather.get(cx).unwrap_or_default();
        let details = weather.details.as_ref();

        let mut content = div().flex().flex_col().gap_3().child(
            row()
                .justify_between()
                .child(
                    label("現在の天気")
                        .text_size(px(15.))
                        .font_weight(FontWeight::SEMIBOLD),
                )
                .child(
                    button(
                        "close-weather",
                        "天気の詳細を閉じる",
                        move |_, cx| {
                            close.close(Panel::Weather, display, cx);
                        },
                    )
                    .child(icons::icon(Icon::Close)),
                ),
        );

        if weather.status == WeatherStatus::Ready || details.is_some() {
            let place = details.and_then(|details| {
                administrative_name(details.prefecture.as_deref(), details.city.as_deref())
            });
            content = content.child(weather_location(place));
        }

        content = match weather.status {
            WeatherStatus::Ready => content
                .child(current_weather(&weather, details))
                .children(details.and_then(weather_metrics)),
            WeatherStatus::Loading => content.child(muted("天気を取得しています…").text_center()),
            WeatherStatus::NotConfigured => content
                .child(label("天気が設定されていません").text_center())
                .child(muted("OpenWeatherMap の API キーを設定してください。").text_center()),
            WeatherStatus::Error => content.child(
                label("天気を取得できません")
                    .text_color(rgb(theme::DANGER))
                    .text_center(),
            ),
        };

        self.desktop
            .panel_root(Panel::Weather, display, window)
            .child(
                self.glass
                    .element(GlassState::default(), cx)
                    .w(px(WEATHER_WIDTH))
                    .max_w_full()
                    .p_4()
                    .child(content),
            )
    }
}

fn weather_location(place: Option<String>) -> Div {
    if let Some(place) = place {
        row()
            .justify_center()
            .child(icons::icon(Icon::LocationPin))
            .child(
                label(place)
                    .min_w_0()
                    .text_size(px(19.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .truncate(),
            )
    } else {
        muted("都道府県・市は不明").text_center()
    }
}

fn current_weather(weather: &WeatherState, details: Option<&WeatherDetails>) -> Div {
    let description = details
        .and_then(|details| details.description.as_deref())
        .and_then(nonblank)
        .unwrap_or_else(|| condition_label(weather.condition));
    let temperature = format_temperature(weather.temperature_c).unwrap_or_else(|| "—".to_owned());

    div()
        .flex()
        .items_center()
        .text_center()
        .child(
            div()
                .w_1_2()
                .flex()
                .justify_center()
                .child(weather_icon(weather.condition).render(SECONDARY, 50.)),
        )
        .child(
            div()
                .w_1_2()
                .min_w_0()
                .flex()
                .flex_col()
                .gap_1()
                .child(
                    label(temperature)
                        .font_family(DATA_FONT)
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(32.))
                        .line_height(px(34.))
                        .truncate(),
                )
                .child(muted(description.to_owned())),
        )
}

pub(super) fn format_temperature(temperature_c: Option<f64>) -> Option<String> {
    temperature_c.map(|temperature| format!("{}℃", temperature.round() as i32))
}

fn weather_metrics(details: &WeatherDetails) -> Option<Div> {
    let mut values = metric_values(details).into_iter().flatten().peekable();
    values.peek()?;
    let mut metrics = div().flex().flex_col().gap_2().text_center();
    while let Some(first) = values.next() {
        let pair = [Some(first), values.next()];
        metrics = metrics.child(row().items_start().gap_3().children(
            pair.into_iter().flatten().map(|(name, value)| {
                div()
                    .flex_1()
                    .min_w_0()
                    .child(muted(name).text_size(px(11.)))
                    .child(label(value).font_family(DATA_FONT).text_size(px(15.)))
            }),
        ));
    }
    Some(metrics)
}

fn metric_values(details: &WeatherDetails) -> [Option<(&'static str, String)>; 4] {
    [
        details
            .feels_like_c
            .map(|value| ("体感温度", format!("{value:.1} ℃"))),
        details
            .humidity_percent
            .map(|value| ("湿度", format!("{value}%"))),
        details
            .wind_speed_mps
            .map(|value| ("風速", format!("{value:.1} m/s"))),
        details
            .pressure_hpa
            .map(|value| ("気圧", format!("{value} hPa"))),
    ]
}

fn nonblank(value: &str) -> Option<&str> {
    let value = value.trim();
    (!value.is_empty()).then_some(value)
}

fn administrative_name(prefecture: Option<&str>, city: Option<&str>) -> Option<String> {
    match (prefecture.and_then(nonblank), city.and_then(nonblank)) {
        (Some(prefecture), Some(city)) => Some(format!("{prefecture} {city}")),
        (Some(value), None) | (None, Some(value)) => Some(value.to_owned()),
        (None, None) => None,
    }
}

fn condition_label(condition: WeatherCondition) -> &'static str {
    match condition {
        WeatherCondition::ClearDay | WeatherCondition::ClearNight => "晴れ",
        WeatherCondition::CloudyDay | WeatherCondition::CloudyNight => "曇り",
        WeatherCondition::ShowerRain => "にわか雨",
        WeatherCondition::RainDay | WeatherCondition::RainNight => "雨",
        WeatherCondition::Thunder => "雷雨",
        WeatherCondition::Snow => "雪",
        WeatherCondition::Fog => "霧",
        WeatherCondition::Unknown => "天気の状態は不明",
    }
}

pub(super) fn weather_icon(condition: WeatherCondition) -> Icon {
    match condition {
        WeatherCondition::ClearDay => Icon::WeatherClearDay,
        WeatherCondition::ClearNight => Icon::WeatherClearNight,
        WeatherCondition::CloudyDay => Icon::WeatherCloudyDay,
        WeatherCondition::CloudyNight => Icon::WeatherCloudyNight,
        WeatherCondition::ShowerRain => Icon::WeatherShowerRain,
        WeatherCondition::RainDay => Icon::WeatherRainDay,
        WeatherCondition::RainNight => Icon::WeatherRainNight,
        WeatherCondition::Thunder => Icon::WeatherThunder,
        WeatherCondition::Snow => Icon::WeatherSnow,
        WeatherCondition::Fog => Icon::WeatherFog,
        WeatherCondition::Unknown => Icon::WeatherUnknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bkss_ui::effects::GlassDecoration;
    use gpui::{AvailableSpace, Bounds, Pixels, TestAppContext, TextAlign, point, size};
    use std::cell::Cell;

    #[test]
    fn weather_icon_stays_centered_beside_the_readout_when_the_condition_wraps() {
        let mut cx = TestAppContext::single();
        let cx = cx.add_empty_window();
        let weather = WeatherState {
            temperature_c: Some(-12.),
            condition: WeatherCondition::RainDay,
            ..WeatherState::default()
        };
        let long_condition = "強い雨が続き、ときどき雷を伴います。".repeat(3);
        for width in [px(WEATHER_WIDTH), px(216.)] {
            let [short_height, long_height] =
                ["小雨", long_condition.as_str()].map(|description| {
                    let details = WeatherDetails {
                        description: Some(description.into()),
                        feels_like_c: None,
                        humidity_percent: None,
                        wind_speed_mps: None,
                        pressure_hpa: None,
                        prefecture: None,
                        city: None,
                    };
                    let bounds = Rc::new(Cell::new([Bounds::<Pixels>::default(); 2]));
                    let measured = bounds.clone();
                    cx.draw(
                        point(px(0.), px(0.)),
                        size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                        |_, _| {
                            let summary = current_weather(&weather, Some(&details))
                                .on_children_prepainted(move |children, window, _| {
                                    assert_eq!(window.text_style().text_align, TextAlign::Center);
                                    measured.set(children.try_into().unwrap());
                                });
                            let glass = GlassDecoration::new()
                                .w(px(WEATHER_WIDTH))
                                .max_w_full()
                                .p_4()
                                .child(div().flex().flex_col().child(summary));
                            div()
                                .w(width)
                                .font_family(theme::FONT)
                                .text_size(px(12.))
                                .child(glass)
                        },
                    );

                    let [icon_column, readout] = bounds.get();
                    assert_eq!(icon_column.left(), px(16.));
                    assert_eq!(readout.right(), width - px(16.));
                    assert_eq!(icon_column.right(), readout.left());
                    assert_eq!(icon_column.size.width, readout.size.width);
                    assert_eq!(icon_column.size.height, px(50.));
                    assert!((icon_column.center().y - readout.center().y).abs() <= px(1.));
                    readout.size.height
                });
            assert!(long_height > short_height);
        }
    }

    #[test]
    fn location_pin_and_place_stay_centered_together() {
        let mut cx = TestAppContext::single();
        let cx = cx.add_empty_window();
        for panel_width in [WEATHER_WIDTH, 216.] {
            let width = px(panel_width - 32.);
            for place in ["京都府 京都市".to_owned(), "長い地名".repeat(10)] {
                cx.draw(
                    point(px(0.), px(0.)),
                    size(AvailableSpace::MaxContent, AvailableSpace::MaxContent),
                    |_, _| {
                        weather_location(Some(place))
                            .w(width)
                            .font_family(theme::FONT)
                            .on_children_prepainted(move |children, _, _| {
                                let [pin, place]: [Bounds<Pixels>; 2] =
                                    children.try_into().unwrap();
                                let left = pin.left();
                                let right = width - place.right();
                                assert!(left >= px(0.) && right >= px(0.));
                                assert!((left - right).abs() <= px(1.));
                                assert_eq!(pin.size.width, px(16.));
                                assert!(place.left() > pin.right());
                            })
                    },
                );
            }
        }
    }

    #[test]
    fn prefecture_precedes_city_and_missing_names_do_not_yield_placeholders() {
        for (prefecture, city, expected) in [
            (Some(" 京都府 "), Some("京都市"), Some("京都府 京都市")),
            (Some("京都府"), None, Some("京都府")),
            (Some(" "), Some("京都市"), Some("京都市")),
            (None, Some(" "), None),
        ] {
            assert_eq!(administrative_name(prefecture, city).as_deref(), expected);
        }
    }

    #[test]
    fn temperatures_keep_legacy_units_and_rounding() {
        assert_eq!(format_temperature(Some(-12.5)).as_deref(), Some("-13℃"));
        assert_eq!(format_temperature(Some(-12.4)).as_deref(), Some("-12℃"));
        assert_eq!(format_temperature(Some(0.4)).as_deref(), Some("0℃"));
        assert_eq!(format_temperature(None), None);
    }

    #[test]
    fn optional_measurements_keep_units_and_distinguish_zero_from_missing() {
        let details = WeatherDetails {
            description: None,
            feels_like_c: Some(-1.5),
            humidity_percent: Some(0),
            wind_speed_mps: None,
            pressure_hpa: Some(1005),
            prefecture: None,
            city: None,
        };
        assert_eq!(
            metric_values(&details),
            [
                Some(("体感温度", "-1.5 ℃".into())),
                Some(("湿度", "0%".into())),
                None,
                Some(("気圧", "1005 hPa".into())),
            ]
        );
    }

    #[test]
    fn weather_icons_keep_day_and_night_conditions_distinct() {
        for (day, night) in [
            (WeatherCondition::ClearDay, WeatherCondition::ClearNight),
            (WeatherCondition::CloudyDay, WeatherCondition::CloudyNight),
            (WeatherCondition::RainDay, WeatherCondition::RainNight),
        ] {
            assert_ne!(weather_icon(day), weather_icon(night));
        }
    }
}
