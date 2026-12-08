use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, path::PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum CaptureTarget {
    Desktop,
    Window {
        title: String,
    },
    Region {
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    Camera {
        device: String,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub(crate) enum Overlay {
    Image {
        path: PathBuf,
        x: i32,
        y: i32,
    },
    Camera {
        device: String,
        x: i32,
        y: i32,
        width: u32,
        height: u32,
    },
    Text {
        text: String,
        x: i32,
        y: i32,
        size: u32,
    },
}

fn yes() -> bool {
    true
}
fn primary_selection() -> Option<usize> {
    Some(0)
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Dimensions {
    pub width: u32,
    pub height: u32,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct Source {
    #[serde(flatten)]
    pub kind: Overlay,
    #[serde(default = "yes")]
    pub visible: bool,
    #[serde(default)]
    pub locked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Dimensions>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}
impl<'de> Deserialize<'de> for Source {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let value = serde_json::Value::deserialize(deserializer)?;
        let kind: Overlay = serde_json::from_value(value.clone()).map_err(D::Error::custom)?;
        #[derive(Deserialize)]
        struct Properties {
            #[serde(default = "yes")]
            visible: bool,
            #[serde(default)]
            locked: bool,
            #[serde(default)]
            dimensions: Option<Dimensions>,
        }
        let props: Properties = serde_json::from_value(value.clone()).map_err(D::Error::custom)?;
        let mut extra = value
            .as_object()
            .ok_or_else(|| D::Error::custom("Fuente inválida"))?
            .clone();
        for key in serde_json::to_value(&kind)
            .map_err(D::Error::custom)?
            .as_object()
            .unwrap()
            .keys()
        {
            extra.remove(key);
        }
        for key in ["visible", "locked", "dimensions"] {
            extra.remove(key);
        }
        Ok(Self {
            kind,
            visible: props.visible,
            locked: props.locked,
            dimensions: props.dimensions,
            extra: extra.into_iter().collect(),
        })
    }
}
impl From<Overlay> for Source {
    fn from(kind: Overlay) -> Self {
        Self {
            kind,
            visible: true,
            locked: false,
            dimensions: None,
            extra: BTreeMap::new(),
        }
    }
}
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Scene {
    #[serde(default)]
    pub(crate) target: Option<CaptureTarget>,
    pub(crate) name: String,
    pub(crate) overlays: Vec<Source>,
    #[serde(default = "yes")]
    pub primary_present: bool,
    #[serde(default = "yes")]
    pub primary_visible: bool,
    #[serde(default)]
    pub primary_locked: bool,
    #[serde(default = "primary_selection")]
    pub selected_source: Option<usize>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}
impl Default for Scene {
    fn default() -> Self {
        Self {
            target: None,
            name: "Escena 1".into(),
            overlays: vec![],
            primary_present: true,
            primary_visible: true,
            primary_locked: false,
            selected_source: Some(0),
            extra: BTreeMap::new(),
        }
    }
}
impl Scene {
    pub fn selected(&self) -> Option<usize> {
        self.selected_source.filter(|&index| self.contains(index))
    }
    pub fn contains(&self, index: usize) -> bool {
        if index == 0 {
            self.primary_present
        } else {
            index <= self.overlays.len()
        }
    }
    pub fn locked(&self, index: usize) -> bool {
        if index == 0 {
            self.primary_locked
        } else {
            self.overlays
                .get(index - 1)
                .is_some_and(|source| source.locked)
        }
    }
    pub fn visible(&self, index: usize) -> bool {
        if index == 0 {
            self.primary_present && self.primary_visible
        } else {
            self.overlays
                .get(index - 1)
                .is_some_and(|source| source.visible)
        }
    }
    pub fn select(&mut self, index: usize) -> Result<(), String> {
        if !self.contains(index) {
            return Err("La fuente ya no existe".into());
        }
        self.selected_source = Some(index);
        Ok(())
    }
    pub fn add(&mut self, overlay: Overlay) {
        self.overlays.push(overlay.into());
        self.selected_source = Some(self.overlays.len());
    }
    pub fn set_primary(&mut self, target: CaptureTarget) -> Result<(), String> {
        if self.primary_present && self.primary_locked {
            return Err("Desbloquea la fuente principal antes de sustituirla".into());
        }
        if let CaptureTarget::Camera { device } = &target {
            if self.overlays.iter().any(
                |source| matches!(&source.kind,Overlay::Camera{device:other,..} if other==device),
            ) {
                return Err(
                    "La cámara ya está añadida como capa; quítala antes de usarla como principal"
                        .into(),
                );
            }
        }
        self.target = Some(target);
        self.primary_present = true;
        self.primary_visible = true;
        self.selected_source = Some(0);
        Ok(())
    }
    pub fn remove(&mut self, index: usize) -> Result<(), String> {
        self.require_unlocked(index)?;
        let selected = self.selected_source;
        if index == 0 {
            self.primary_present = false;
        } else {
            self.overlays.remove(index - 1);
        }
        self.selected_source = if selected != Some(index) {
            selected.map(|i| if index > 0 && i > index { i - 1 } else { i })
        } else if self.primary_present {
            Some(0)
        } else if !self.overlays.is_empty() {
            Some(index.min(self.overlays.len()).max(1))
        } else {
            None
        };
        Ok(())
    }
    pub fn replace_source(
        &mut self,
        index: usize,
        kind: Overlay,
        dimensions: Option<Dimensions>,
    ) -> Result<(), String> {
        self.require_unlocked(index)?;
        match &kind {
            Overlay::Camera {
                x,
                y,
                width,
                height,
                ..
            } => validate_geometry(*x, *y, *width, *height)?,
            Overlay::Image { x, y, .. } => {
                let (width, height) = dimensions
                    .as_ref()
                    .map(|size| (size.width, size.height))
                    .unwrap_or((2, 2));
                validate_geometry(*x, *y, width, height)?;
            }
            Overlay::Text { text, x, y, size } => {
                validate_geometry(*x, *y, 2, 2)?;
                validate_text(text, *size)?;
            }
        }
        let source = self
            .overlays
            .get_mut(
                index
                    .checked_sub(1)
                    .ok_or("Selecciona una capa; el fondo se elige desde Dispositivos")?,
            )
            .ok_or("La fuente ya no existe")?;
        source.kind = kind;
        source.dimensions = dimensions;
        Ok(())
    }
    pub fn move_source(&mut self, index: usize, delta: isize) -> Result<(), String> {
        self.require_unlocked(index)?;
        let destination = index
            .checked_add_signed(delta)
            .ok_or("No se puede mover más abajo")?;
        if index == 0 || destination == 0 || destination > self.overlays.len() {
            return Err(
                "La fuente principal siempre es el fondo; solo se ordenan las capas".into(),
            );
        }
        self.require_unlocked(destination)?;
        self.overlays.swap(index - 1, destination - 1);
        self.selected_source = match self.selected_source {
            Some(i) if i == index => Some(destination),
            Some(i) if i == destination => Some(index),
            other => other,
        };
        Ok(())
    }
    pub fn toggle_visible(&mut self, index: usize) -> Result<(), String> {
        if !self.contains(index) {
            return Err("La fuente ya no existe".into());
        }
        if index == 0 {
            self.primary_visible = !self.primary_visible;
        } else {
            self.overlays[index - 1].visible = !self.overlays[index - 1].visible;
        }
        Ok(())
    }
    pub fn toggle_lock(&mut self, index: usize) -> Result<(), String> {
        if !self.contains(index) {
            return Err("La fuente ya no existe".into());
        }
        if index == 0 {
            self.primary_locked = !self.primary_locked;
        } else {
            self.overlays[index - 1].locked = !self.overlays[index - 1].locked;
        }
        Ok(())
    }
    pub fn require_unlocked(&self, index: usize) -> Result<(), String> {
        if !self.contains(index) {
            Err("La fuente ya no existe".into())
        } else if self.locked(index) {
            Err("Desbloquea la fuente antes de editarla, moverla o quitarla".into())
        } else {
            Ok(())
        }
    }
}
pub fn rename_scene(scenes: &mut [Scene], index: usize, name: &str) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty() || name.chars().count() > 80 || name.chars().any(char::is_control) {
        return Err("El nombre de escena debe tener entre 1 y 80 caracteres".into());
    }
    scenes.get_mut(index).ok_or("La escena ya no existe")?.name = name.into();
    Ok(())
}
pub fn duplicate_scene(
    scenes: &mut Vec<Scene>,
    index: usize,
    fallback: &CaptureTarget,
) -> Result<usize, String> {
    let mut scene = scenes.get(index).ok_or("La escena ya no existe")?.clone();
    if scene.target.is_none() {
        scene.target = Some(fallback.clone());
    }
    let original = scene.name.clone();
    let mut suffix = 1;
    loop {
        scene.name = if suffix == 1 {
            format!("{original} — copia")
        } else {
            format!("{original} — copia {suffix}")
        };
        if !scenes.iter().any(|existing| existing.name == scene.name) {
            break;
        }
        suffix += 1;
    }
    scenes.push(scene);
    Ok(scenes.len() - 1)
}
pub fn delete_scene(scenes: &mut Vec<Scene>, active: usize) -> Result<usize, String> {
    if scenes.len() <= 1 {
        return Err("Conserva al menos una escena".into());
    }
    if active >= scenes.len() {
        return Err("La escena ya no existe".into());
    }
    scenes.remove(active);
    Ok(active.min(scenes.len() - 1))
}
pub fn validate_geometry(x: i32, y: i32, width: u32, height: u32) -> Result<(), String> {
    if x.unsigned_abs() > 32768
        || y.unsigned_abs() > 32768
        || !(2..=8192).contains(&width)
        || !(2..=8192).contains(&height)
    {
        Err("Posición entre −32768 y 32768; dimensiones entre 2 y 8192 píxeles".into())
    } else {
        Ok(())
    }
}
pub fn validate_text(text: &str, size: u32) -> Result<(), String> {
    if text.trim().is_empty()
        || text.chars().count() > 4096
        || text.contains('\0')
        || !(1..=512).contains(&size)
    {
        Err("Texto entre 1 y 4096 caracteres y tamaño entre 1 y 512 píxeles".into())
    } else {
        Ok(())
    }
}

pub(crate) fn active_target<'a>(
    scenes: &'a [Scene],
    active_scene: usize,
    fallback: &'a CaptureTarget,
) -> &'a CaptureTarget {
    scenes
        .get(active_scene)
        .and_then(|scene| scene.target.as_ref())
        .unwrap_or(fallback)
}

pub(crate) fn next_scene_index(active_scene: usize, scene_count: usize) -> usize {
    if scene_count == 0 {
        active_scene
    } else {
        (active_scene + 1) % scene_count
    }
}

pub(crate) fn append_scene(scenes: &mut Vec<Scene>) -> usize {
    let mut next = scenes.len() + 1;
    while scenes
        .iter()
        .any(|scene| scene.name == format!("Escena {next}"))
    {
        next += 1;
    }
    scenes.push(Scene {
        target: Some(CaptureTarget::Desktop),
        name: format!("Escena {next}"),
        overlays: vec![],
        ..Scene::default()
    });
    scenes.len() - 1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycling_wraps_and_empty_collections_keep_the_current_index() {
        assert_eq!(next_scene_index(0, 3), 1);
        assert_eq!(next_scene_index(2, 3), 0);
        assert_eq!(next_scene_index(0, 1), 0);
        assert_eq!(next_scene_index(7, 0), 7);
    }

    #[test]
    fn appending_scene_preserves_previous_scenes_and_selects_the_new_desktop() {
        let mut scenes = vec![Scene {
            target: None,
            name: "Principal".into(),
            overlays: vec![],
            ..Scene::default()
        }];
        let index = append_scene(&mut scenes);
        assert_eq!(index, 1);
        assert_eq!(scenes[0].name, "Principal");
        assert!(scenes[0].target.is_none());
        assert_eq!(scenes[index].name, "Escena 2");
        assert!(matches!(scenes[index].target, Some(CaptureTarget::Desktop)));
        assert!(scenes[index].overlays.is_empty());
    }
}
#[cfg(test)]
mod phase5_tests {
    use super::*;
    #[test]
    fn legacy_source_keeps_unknown_fields_but_not_kind_fields_in_extra() {
        let source: Source = serde_json::from_value(
            serde_json::json!({"type":"image","path":"logo.png","x":10,"y":20,"future":"keep"}),
        )
        .unwrap();
        assert_eq!(
            source.extra,
            BTreeMap::from([("future".into(), serde_json::json!("keep"))])
        );
        assert!(source.visible && !source.locked);
    }
}
